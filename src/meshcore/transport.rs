use std::{
    io::{self, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    pin::Pin,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use btleplug::{
    api::{
        BDAddr, Central, CharPropFlags, Characteristic, Manager as _, Peripheral as _, ScanFilter, ValueNotification,
        WriteType,
    },
    platform::{Manager, Peripheral},
};
use futures::{Stream, StreamExt};
use serialport::SerialPort;
use uuid::Uuid;

use super::companion::{MAX_FRAME, TIMEOUT};

const UART_SERVICE: Uuid = Uuid::from_u128(0x6e400001_b5a3_f393_e0a9_e50e24dcca9e);
const UART_RX: Uuid = Uuid::from_u128(0x6e400002_b5a3_f393_e0a9_e50e24dcca9e);
const UART_TX: Uuid = Uuid::from_u128(0x6e400003_b5a3_f393_e0a9_e50e24dcca9e);

pub enum Transport {
    Tcp(TcpStream),
    Serial(Box<dyn SerialPort>),
    Ble(Box<BleTransport>),
}

impl Transport {
    pub fn tcp(endpoint: &str) -> Result<Self> {
        let addresses = endpoint.to_socket_addrs().context("Resolving companion address")?;
        let mut last_error = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, TIMEOUT) {
                Ok(stream) => {
                    stream.set_write_timeout(Some(TIMEOUT))?;
                    stream.set_nodelay(true)?;
                    return Ok(Self::Tcp(stream));
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.context("No companion addresses found")?)
            .with_context(|| format!("Connecting to MeshCore companion at {endpoint}"))
    }

    pub fn serial(path: &str) -> Result<Self> {
        let port = serialport::new(path, 115_200)
            .timeout(TIMEOUT)
            .open()
            .with_context(|| format!("Opening MeshCore serial companion {path}"))?;
        Ok(Self::Serial(port))
    }

    pub fn ble(address: BDAddr, name: Option<&str>) -> Result<Self> {
        let runtime = tokio::runtime::Handle::current();
        let result = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(20), BleTransport::connect(address, name)).await
        });
        Ok(Self::Ble(Box::new(
            result.context("Timed out connecting to MeshCore Bluetooth companion")??,
        )))
    }

    pub fn write(&mut self, payload: &[u8]) -> Result<()> {
        if let Self::Ble(ble) = self {
            return ble.write(payload);
        }
        let length = u16::try_from(payload.len())?.to_le_bytes();
        let mut frame = Vec::with_capacity(payload.len() + 3);
        frame.extend([b'<', length[0], length[1]]);
        frame.extend(payload);
        match self {
            Self::Tcp(stream) => stream.write_all(&frame),
            Self::Serial(port) => {
                port.set_timeout(TIMEOUT)?;
                port.write_all(&frame)
            }
            Self::Ble(_) => unreachable!(),
        }
        .context("Writing MeshCore companion frame")
    }

    pub fn read(&mut self, deadline: Instant) -> Result<Vec<u8>> {
        if let Self::Ble(ble) = self {
            let data = ble.read(deadline)?;
            ensure!((1..=MAX_FRAME).contains(&data.len()), "Invalid MeshCore BLE frame size");
            return Ok(data);
        }
        // Serial firmware may produce unframed boot messages between frames.
        let mut marker = [0];
        loop {
            self.read_until(&mut marker, deadline)?;
            if marker[0] == b'>' {
                break;
            }
            ensure!(matches!(self, Self::Serial(_)), "Invalid MeshCore TCP frame marker");
        }
        let mut header = [0; 2];
        self.read_until(&mut header, deadline)?;
        let length = usize::from(u16::from_le_bytes(header));
        ensure!(
            (1..=MAX_FRAME).contains(&length),
            "Invalid MeshCore frame length {length}"
        );
        let mut frame = vec![0; length];
        self.read_until(&mut frame, deadline)?;
        Ok(frame)
    }

    fn read_until(&mut self, mut buffer: &mut [u8], deadline: Instant) -> Result<()> {
        while !buffer.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(!remaining.is_zero(), "Timed out waiting for MeshCore companion");
            let result = match self {
                Self::Tcp(stream) => {
                    stream.set_read_timeout(Some(remaining))?;
                    stream.read(buffer)
                }
                Self::Serial(port) => {
                    port.set_timeout(remaining)?;
                    port.read(buffer)
                }
                Self::Ble(_) => unreachable!(),
            };
            match result {
                Ok(0) => bail!("MeshCore companion disconnected"),
                Ok(count) => buffer = &mut buffer[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error).context("Reading MeshCore companion response"),
            }
        }
        Ok(())
    }
}

pub struct BleTransport {
    peripheral: Peripheral,
    rx: Characteristic,
    write_type: WriteType,
    notifications: Pin<Box<dyn Stream<Item = ValueNotification> + Send>>,
}

impl BleTransport {
    async fn connect(address: BDAddr, name: Option<&str>) -> Result<Self> {
        let peripherals = scan_ble(Duration::from_secs(3)).await?;
        let mut names = Vec::new();
        let mut exact = None;
        for peripheral in peripherals {
            if peripheral.address() == address && address != BDAddr::default() {
                exact = Some(peripheral);
                break;
            }
            if let Some(name) = name
                && peripheral.properties().await?.and_then(|p| p.local_name).as_deref() == Some(name)
            {
                names.push(peripheral);
            }
        }
        let peripheral = match exact {
            Some(device) => device,
            None if names.len() == 1 => names.pop().expect("one device matched"),
            None if names.len() > 1 => bail!("Several BLE companions have this name; select a unique address"),
            None => bail!("MeshCore BLE companion not found. If it requires pairing, pair it in the OS first"),
        };
        peripheral.connect().await?;
        let result = Self::subscribe(peripheral.clone()).await;
        if result.is_err() {
            let _ = peripheral.disconnect().await;
        }
        result
    }

    async fn subscribe(peripheral: Peripheral) -> Result<Self> {
        peripheral.discover_services().await?;
        let characteristics = peripheral.characteristics();
        let rx = characteristics
            .iter()
            .find(|c| c.uuid == UART_RX && c.service_uuid == UART_SERVICE)
            .context("MeshCore BLE RX characteristic missing")?
            .clone();
        let tx = characteristics
            .iter()
            .find(|c| c.uuid == UART_TX && c.service_uuid == UART_SERVICE)
            .context("MeshCore BLE TX characteristic missing")?;
        let write_type = if rx.properties.contains(CharPropFlags::WRITE_WITHOUT_RESPONSE) {
            WriteType::WithoutResponse
        } else {
            WriteType::WithResponse
        };
        let notifications = peripheral.notifications().await?;
        peripheral.subscribe(tx).await?;
        Ok(Self {
            peripheral,
            rx,
            write_type,
            notifications,
        })
    }

    fn write(&self, payload: &[u8]) -> Result<()> {
        tokio::runtime::Handle::current().block_on(async {
            tokio::time::timeout(TIMEOUT, self.peripheral.write(&self.rx, payload, self.write_type)).await??;
            Ok(())
        })
    }

    fn read(&mut self, deadline: Instant) -> Result<Vec<u8>> {
        tokio::runtime::Handle::current().block_on(async {
            let deadline = tokio::time::Instant::from_std(deadline);
            while let Some(notification) = tokio::time::timeout_at(deadline, self.notifications.next()).await? {
                if notification.uuid == UART_TX {
                    return Ok(notification.value);
                }
            }
            bail!("MeshCore BLE notifications ended")
        })
    }
}

impl Drop for BleTransport {
    fn drop(&mut self) {
        let peripheral = self.peripheral.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = peripheral.disconnect().await;
            });
        }
    }
}

pub async fn scan_ble(duration: Duration) -> Result<Vec<Peripheral>> {
    let manager = Manager::new().await?;
    let adapters = manager.adapters().await?;
    let mut scanning = Vec::new();
    for adapter in adapters {
        let filter = ScanFilter {
            services: vec![UART_SERVICE],
        };
        if adapter.start_scan(filter).await.is_ok() {
            scanning.push(adapter);
        }
    }
    if scanning.is_empty() {
        return Ok(Vec::new());
    }
    tokio::time::sleep(duration).await;
    let mut found = Vec::new();
    for adapter in scanning {
        let _ = adapter.stop_scan().await;
        for peripheral in adapter.peripherals().await? {
            if peripheral.properties().await?.is_some_and(|p| {
                p.services.contains(&UART_SERVICE)
                    || p.local_name
                        .as_deref()
                        .is_some_and(|name| name.starts_with("MeshCore-"))
            }) {
                found.push(peripheral);
            }
        }
    }
    Ok(found)
}
