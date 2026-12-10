use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
    DefaultTerminal, Frame,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    widgets::{Block, List, ListState, Paragraph, Wrap},
};
use std::time::{Duration, Instant};

use crate::companion::{Companion, Conversation, Destination, MAX_TEXT, Message};

pub fn run(conversations: Vec<Conversation>, companion: &mut Companion) -> Result<()> {
    let mut terminal = ratatui::try_init()?;
    let result = Chat {
        conversations,
        selected: 0,
        history: Vec::new(),
        draft: String::new(),
        status: String::new(),
        scroll: 0,
    }
    .run(&mut terminal, companion);
    ratatui::restore();
    result
}

struct Chat {
    conversations: Vec<Conversation>,
    selected: usize,
    history: Vec<Message>,
    draft: String,
    status: String,
    scroll: u16,
}

impl Chat {
    fn run(&mut self, terminal: &mut DefaultTerminal, companion: &mut Companion) -> Result<()> {
        let mut next_poll = Instant::now();
        loop {
            terminal.draw(|frame| self.draw(frame, &companion.name))?;
            if event::poll(Duration::from_millis(100))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press || key.kind == KeyEventKind::Repeat {
                        match key.code {
                            KeyCode::Esc => return Ok(()),
                            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
                            KeyCode::Tab | KeyCode::Down => self.select_next(),
                            KeyCode::BackTab | KeyCode::Up => self.select_previous(),
                            KeyCode::PageUp => self.scroll = self.scroll.saturating_add(8),
                            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(8),
                            KeyCode::Backspace => {
                                self.draft.pop();
                            }
                            KeyCode::Enter if !self.draft.trim().is_empty() => self.send(companion)?,
                            KeyCode::Char(character)
                                if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                            {
                                if self.draft.len() + character.len_utf8() <= MAX_TEXT {
                                    self.draft.push(character);
                                    self.status.clear();
                                } else {
                                    self.status = format!("Limit: {MAX_TEXT} UTF-8 bytes");
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            if Instant::now() >= next_poll {
                match companion.next_message()? {
                    Some(message) => self.receive(message),
                    None => next_poll = Instant::now() + Duration::from_secs(1),
                }
            }
        }
    }

    fn select_next(&mut self) {
        if !self.conversations.is_empty() {
            self.selected = (self.selected + 1) % self.conversations.len();
            self.scroll = 0;
        }
    }

    fn select_previous(&mut self) {
        if !self.conversations.is_empty() {
            self.selected = self.selected.checked_sub(1).unwrap_or(self.conversations.len() - 1);
            self.scroll = 0;
        }
    }

    fn send(&mut self, companion: &mut Companion) -> Result<()> {
        let Some(conversation) = self.conversations.get(self.selected) else {
            self.status = "Configure a channel or add a contact on the companion first".into();
            return Ok(());
        };
        match companion.send(&conversation.destination, &self.draft) {
            Ok(()) => {
                self.history.push(Message {
                    destination: conversation.destination.clone(),
                    text: std::mem::take(&mut self.draft),
                    outgoing: true,
                });
                self.scroll = 0;
                self.status = "Accepted by companion".into();
            }
            Err(error) => {
                // A timeout can leave a late reply on the stream. End the session
                // instead of attributing that reply to the next send.
                return Err(error.context(format!("Sending to {} failed", conversation.name)));
            }
        }
        Ok(())
    }

    fn receive(&mut self, message: Message) {
        if !self
            .conversations
            .iter()
            .any(|entry| entry.destination == message.destination)
        {
            let name = match &message.destination {
                Destination::Channel(index) => format!("Channel {index}"),
                Destination::Contact(prefix) => prefix.iter().map(|byte| format!("{byte:02x}")).collect(),
            };
            self.conversations.push(Conversation {
                destination: message.destination.clone(),
                name,
            });
        }
        self.history.push(message);
    }

    fn draw(&self, frame: &mut Frame, device_name: &str) {
        let [header, main, input, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let [sidebar, chat] = Layout::horizontal([Constraint::Percentage(31), Constraint::Min(0)]).areas(main);

        frame.render_widget(
            Paragraph::new(format!(" Termtastic MC  ·  {device_name}"))
                .style(Style::default().add_modifier(Modifier::BOLD)),
            header,
        );
        let list = List::new(self.conversations.iter().map(|entry| entry.name.as_str()))
            .block(Block::bordered().title("Chats"))
            .highlight_symbol("› ")
            .highlight_style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD));
        let mut state =
            ListState::default().with_selected(self.conversations.get(self.selected).map(|_| self.selected));
        frame.render_stateful_widget(list, sidebar, &mut state);

        let conversation = self.conversations.get(self.selected);
        let history_block = Block::bordered().title(conversation.map_or("Messages", |entry| &entry.name));
        let inner = history_block.inner(chat);
        frame.render_widget(history_block, chat);
        if let Some(entry) = conversation {
            // Wrap before taking a screenful so multi-line messages stay visible at the bottom.
            let width = usize::from(inner.width.max(1));
            let lines: Vec<String> = self
                .history
                .iter()
                .filter(|message| message.destination == entry.destination)
                .flat_map(|message| {
                    let prefix = if message.outgoing { "You: " } else { "" };
                    format!("{prefix}{}", message.text)
                        .lines()
                        .flat_map(|line| textwrap::wrap(line, width).into_iter().map(|chunk| chunk.into_owned()))
                        .collect::<Vec<_>>()
                })
                .collect();
            let height = usize::from(inner.height);
            let bottom = lines
                .len()
                .saturating_sub(usize::from(self.scroll).min(lines.len().saturating_sub(height)));
            let top = bottom.saturating_sub(height);
            frame.render_widget(Paragraph::new(lines[top..bottom].join("\n")), inner);
        }

        frame.render_widget(
            Paragraph::new(self.draft.as_str())
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title("Message")),
            input,
        );
        let status = if self.status.is_empty() {
            "↑↓ Chat   Enter Send   PgUp/PgDn Scroll   Esc Quit"
        } else {
            &self.status
        };
        frame.render_widget(Paragraph::new(status), footer);
    }
}
