'use strict';
const SVG = 'http://www.w3.org/2000/svg';
function svg(tag, attributes, text) {
  const node = document.createElementNS(SVG, tag);
  for (const [name, value] of Object.entries(attributes || {})) node.setAttribute(name, value);
  if (text !== undefined) node.textContent = text;
  return node;
}
const unit = (value, suffix) => value === null || value === undefined ? '–' : value + suffix;
const clock = seconds => new Date(seconds * 1000).toLocaleTimeString([], {hour: '2-digit', minute: '2-digit'});
let signalShown = '';

function tile(label, value) {
  const box = element('div', 'tile');
  box.append(element('small', '', label), element('strong', '', value));
  return box;
}
function table(headings, rows) {
  const scroll = element('div', 'scroll'), grid = element('table');
  const head = element('tr');
  head.append(...headings.map(text => { const cell = element('th', '', text); cell.scope = 'col'; return cell; }));
  const top = element('thead'), body = element('tbody');
  top.append(head);
  body.append(...rows.map(row => { const line = element('tr'); line.append(...row.map(text => element('td', '', text))); return line; }));
  grid.append(top, body);
  scroll.append(grid);
  return scroll;
}
// One series per chart, so the title names it and no legend is needed.
function chart(title, {start, end, low, high, step, marks}) {
  const W = 640, H = 170, L = 38, R = 8, T = 8, B = 22;
  const x = t => L + (t - start) / (end - start) * (W - L - R);
  const y = v => T + (high - v) / (high - low) * (H - T - B);
  const figure = element('figure'), caption = element('figcaption', '', title), detail = element('small', 'readout', ' ');
  const plot = svg('svg', {viewBox: `0 0 ${W} ${H}`, role: 'img', 'aria-label': title});
  for (let v = low; v <= high; v += step) {
    plot.append(svg('line', {x1: L, x2: W - R, y1: y(v), y2: y(v), class: 'grid'}));
    plot.append(svg('text', {x: L - 6, y: y(v) + 4, 'text-anchor': 'end'}, String(v)));
  }
  for (let i = 0; i <= 3; i++) {
    const t = start + (end - start) * i / 3;
    plot.append(svg('text', {x: x(t), y: H - 5, 'text-anchor': i === 0 ? 'start' : i === 3 ? 'end' : 'middle'}, clock(t)));
  }
  const points = marks(x, y, plot);
  const cross = svg('line', {y1: T, y2: H - B, class: 'cross', visibility: 'hidden'});
  plot.append(cross);
  plot.onpointermove = event => {
    if (!points.length) return;
    const at = (event.clientX - plot.getBoundingClientRect().left) / plot.getBoundingClientRect().width * W;
    const nearest = points.reduce((a, b) => Math.abs(b.x - at) < Math.abs(a.x - at) ? b : a);
    cross.setAttribute('x1', nearest.x); cross.setAttribute('x2', nearest.x);
    cross.setAttribute('visibility', 'visible');
    detail.textContent = nearest.text;
  };
  plot.onpointerleave = () => { cross.setAttribute('visibility', 'hidden'); detail.textContent = ' '; };
  figure.append(caption, plot, detail);
  return figure;
}
function quality(data) {
  const start = data.now - 3600, recent = data.packets.filter(p => p.snr !== null && p.time >= start);
  const values = recent.map(p => p.snr);
  const low = Math.floor(Math.min(-10, ...values) / 10) * 10, high = Math.ceil(Math.max(10, ...values) / 10) * 10;
  return chart('Signal above noise per packet, last hour (dB, higher is better)', {start, end: data.now, low, high, step: 10,
    marks: (x, y, plot) => recent.map(p => {
      plot.append(svg('circle', {cx: x(p.time), cy: y(p.snr), r: 4, class: 'mark dot'}));
      return {x: x(p.time), text: `${clock(p.time)} · ${p.type} · ${p.snr} dB · ${unit(p.rssi, ' dBm')}`};
    })});
}
function traffic(data) {
  const end = Math.floor(data.now / 60) * 60 + 60, start = end - 3600, recent = data.minutes.filter(m => m[0] >= start);
  const peak = Math.max(4, ...recent.map(m => m[1])), step = Math.max(1, Math.ceil(peak / 4)), high = step * 4;
  return chart('Packets heard per minute, last hour', {start, end, low: 0, high, step,
    marks: (x, y, plot) => recent.map(m => {
      const height = y(0) - y(m[1]), width = x(start + 60) - x(start) - 2, left = x(m[0]) + 1, r = Math.min(3, height);
      if (m[1]) plot.append(svg('path', {class: 'mark', d: `M${left} ${y(0)}v${-(height - r)}q0 ${-r} ${r} ${-r}h${width - 2 * r}q${r} 0 ${r} ${r}v${height - r}z`}));
      return {x: left + width / 2, text: `${clock(m[0])} · ${m[1]} heard`};
    })});
}
function minutes(seconds) {
  return seconds < 60 ? seconds + ' s' : Math.round(seconds / 60) + ' min';
}
async function loadSignal() {
  const data = await api('/api/signal');
  if (view !== 'signal') return;
  const spot = data.spots[data.spots.length - 1];
  const key = JSON.stringify([data.packets.length && data.packets[data.packets.length - 1].id, data.minutes, data.spots.map(s => [s.label, s.packets, s.errors, Math.floor(s.seconds / 10)]), Math.floor(data.now / 10)]);
  if (key === signalShown && $('signal-data')) return;
  signalShown = key;
  if (!$('signal-data')) {
    const form = element('form', 'inline'), input = element('input'), button = element('button', '', 'Start new spot');
    input.placeholder = 'Spot, such as window'; input.maxLength = 30; input.setAttribute('aria-label', 'Spot name');
    form.append(input, button);
    form.onsubmit = async event => {
      event.preventDefault();
      try { await api('/api/spot', {label: input.value}); input.value = ''; signalShown = ''; await loadSignal(); }
      catch (error) { $('notice').textContent = error.message; }
    };
    const box = element('div'); box.id = 'signal-data';
    $('content').replaceChildren(form, box);
  }
  // Keep the pointer's chart readout steady while it is in use.
  if ($('signal-data').querySelector('svg:hover')) { signalShown = ''; return; }
  const tiles = element('div', 'tiles');
  tiles.append(tile('Spot', spot.label), tile('Packets per minute', unit(spot.per_minute, '')), tile('Signal above noise', unit(spot.snr, ' dB')),
    tile('Signal strength', unit(spot.rssi, ' dBm')));
  const recent = data.packets.slice(-20).reverse();
  $('signal-data').replaceChildren(tiles, quality(data), traffic(data),
    element('h3', '', 'Current spot'),
    element('p', 'empty', 'Session statistics use packets available from the companion.'),
    table(['Spot', 'Started', 'Listened', 'Packets/min', 'Above noise', 'Strength'], [...data.spots].reverse().map(s =>
      [s.label, clock(s.started), minutes(s.seconds), unit(s.per_minute, ''), unit(s.snr, ' dB'), unit(s.rssi, ' dBm')])),
    element('h3', '', 'Latest packets'),
    recent.length ? table(['Time', 'Type', 'Hops', 'Bytes', 'Strength', 'Above noise'], recent.map(p =>
      [clock(p.time), p.type, unit(p.hops, ''), String(p.size), unit(p.rssi, ' dBm'), unit(p.snr, ' dB')])) : element('p', 'empty', 'No packets heard yet.'));
}
