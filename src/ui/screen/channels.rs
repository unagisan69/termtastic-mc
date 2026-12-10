use crate::{
    meshcore::companion::{ChannelChange, ChannelJoin},
    ui::prelude::*,
};

#[derive(Default)]
pub(super) struct ChannelManager {
    selection: ListState,
    dialog: Option<Dialog>,
}

enum Dialog {
    Name {
        with_key: bool,
        input: PopupInputState<'static>,
    },
    Key {
        name: String,
        input: PopupInputState<'static>,
    },
    Leave {
        id: u32,
        name: String,
    },
}

impl ChannelManager {
    pub(super) fn hotkeys(&self, state: &State) -> Vec<Hotkey> {
        match self.dialog {
            Some(Dialog::Name { with_key, .. }) => vec![
                Hotkey::new("enter", if with_key { "next" } else { "join channel" }),
                Hotkey::new("esc", "cancel"),
            ],
            Some(Dialog::Key { .. }) => vec![Hotkey::new("enter", "add channel"), Hotkey::new("esc", "cancel")],
            Some(Dialog::Leave { .. }) => vec![Hotkey::new("enter", "leave channel"), Hotkey::new("esc", "cancel")],
            None => {
                let mut hotkeys = vec![
                    Hotkey::new("a", "join hashtag"),
                    Hotkey::new("k", "join with key"),
                    Hotkey::new("esc", "settings"),
                ];
                if state.channels.values().any(|channel| channel.is_enabled) {
                    hotkeys.insert(0, Hotkey::new("↑↓", "select"));
                    hotkeys.insert(2, Hotkey::new("delete", "leave"));
                }
                hotkeys
            }
        }
    }

    pub(super) fn handle_event(&mut self, state: &State, event: &Event) -> UiAction {
        let pressed = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press && key.modifiers.is_empty() => Some(key.code),
            _ => None,
        };
        if self.dialog.is_some() && pressed == Some(KeyCode::Esc) {
            self.dialog = None;
            return UiAction::Consumed;
        }
        match &mut self.dialog {
            Some(Dialog::Name { with_key, input }) => {
                if pressed == Some(KeyCode::Enter) {
                    let name = input.get_value().trim().to_owned();
                    if !*with_key {
                        match ChannelJoin::public_or_hashtag(&name) {
                            Ok(channel) => {
                                self.dialog = None;
                                return UiAction::ChangeMeshCoreChannel(ChannelChange::Add(channel));
                            }
                            Err(error) => input.set_error(error.to_string()),
                        }
                    } else {
                        match ChannelJoin::validate_name(&name) {
                            Ok(()) => {
                                let mut input = PopupInputState::new(
                                    Some("Channel key"),
                                    Some("Paste the shared hex or Base64 key"),
                                    "",
                                );
                                input.mask_input();
                                self.dialog = Some(Dialog::Key { name, input });
                            }
                            Err(error) => input.set_error(error.to_string()),
                        }
                    }
                } else {
                    let _ = input.handle_event(event.clone());
                }
                return UiAction::Consumed;
            }
            Some(Dialog::Key { name, input }) => {
                if pressed == Some(KeyCode::Enter) {
                    let key = input.get_value();
                    if key.trim().is_empty() {
                        input.set_error("Enter the shared channel key");
                        return UiAction::Consumed;
                    }
                    match ChannelJoin::from_input(name.clone(), &key) {
                        Ok(channel) => {
                            self.dialog = None;
                            return UiAction::ChangeMeshCoreChannel(ChannelChange::Add(channel));
                        }
                        Err(error) => input.set_error(error.to_string()),
                    }
                } else {
                    let _ = input.handle_event(event.clone());
                }
                return UiAction::Consumed;
            }
            Some(Dialog::Leave { id, .. }) => {
                if pressed == Some(KeyCode::Enter) {
                    let id = *id;
                    self.dialog = None;
                    return UiAction::ChangeMeshCoreChannel(ChannelChange::Leave(id));
                }
                return UiAction::Consumed;
            }
            None => {}
        }

        let channels = joined_channels(state);
        if self.selection.handle_navigation_events(event, Some(channels.len())) {
            return UiAction::Consumed;
        }
        match pressed {
            Some(KeyCode::Char('a' | 'k')) => {
                let with_key = pressed == Some(KeyCode::Char('k'));
                let (title, hint) = if with_key {
                    ("Join with a shared key", "Channel name")
                } else {
                    ("Join hashtag channel", "Name, for example #local")
                };
                self.dialog = Some(Dialog::Name {
                    with_key,
                    input: PopupInputState::new(Some(title), Some(hint), ""),
                });
                UiAction::Consumed
            }
            Some(KeyCode::Delete | KeyCode::Char('l')) => {
                if let Some(channel) = self.selection.selected.and_then(|index| channels.get(index)) {
                    self.dialog = Some(Dialog::Leave {
                        id: channel.key,
                        name: channel.name.clone(),
                    });
                }
                UiAction::Consumed
            }
            _ => UiAction::Unhandled,
        }
    }

    pub(super) fn render(&mut self, state: &State, frame: &mut Frame, area: Rect) {
        let channels = joined_channels(state);
        self.selection.fix_selection(channels.len());
        let block = Block::bordered()
            .title(" Joined channels ")
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        if channels.is_empty() {
            frame.render_widget(
                Paragraph::new("No channels joined. Press a to join a hashtag channel."),
                inner,
            );
        } else {
            let items = ListBuilder::new(|context| {
                let channel = channels[context.index];
                let line = if context.is_selected {
                    Line::from(format!("› {}", channel.name)).yellow().bold()
                } else {
                    Line::from(format!("  {}", channel.name))
                };
                (line, 1)
            });
            ListView::new(items, channels.len())
                .infinite_scrolling(false)
                .scrollbar(default_scrollbar())
                .render(inner, frame.buffer_mut(), &mut self.selection);
        }
        match &mut self.dialog {
            Some(Dialog::Name { input, .. } | Dialog::Key { input, .. }) => {
                frame.render_stateful_widget(PopupInputWidget::new(60), area, input);
            }
            Some(Dialog::Leave { name, .. }) => {
                frame.render_widget(
                    PopupConfirmWidget::new(
                        format!("Leave {name}? Its local chat history stays on this device."),
                        "leave".to_owned(),
                        "cancel".to_owned(),
                        52,
                        Color::Yellow,
                    ),
                    area,
                );
            }
            None => {}
        }
    }
}

fn joined_channels(state: &State) -> Vec<&Channel> {
    let mut channels = state
        .channels
        .values()
        .filter(|channel| channel.is_enabled)
        .collect::<Vec<_>>();
    channels.sort_by(|left, right| left.name.cmp(&right.name).then(left.key.cmp(&right.key)));
    channels
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn leaving_targets_the_selected_name_after_navigation() {
        let mut state = State::default();
        for (id, name) in [(42, "Zulu"), (17, "Alpha")] {
            let mut channel = Channel::disabled(id);
            channel.name = name.into();
            channel.is_enabled = true;
            state.channels.insert(id, channel);
        }
        let mut manager = ChannelManager::default();
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| manager.render(&state, frame, frame.area()))
            .unwrap();
        let key = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        manager.handle_event(&state, &key(KeyCode::Down));
        assert!(matches!(
            manager.handle_event(&state, &key(KeyCode::Delete)),
            UiAction::Consumed
        ));
        assert!(matches!(
            manager.handle_event(&state, &key(KeyCode::Enter)),
            UiAction::ChangeMeshCoreChannel(ChannelChange::Leave(42))
        ));
    }
}
