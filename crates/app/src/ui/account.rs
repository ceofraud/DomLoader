//! The dialog that offers to register a nick with NickServ when a channel
//! only admits registered nicks (or to identify to one the user has), and
//! follows NickServ's answers until the download can carry on.

use eframe::egui::{self, RichText};

use super::icons::{button, Icon};
use super::{dialog, App};
use crate::engine::{AccountUpdate, Status};
use crate::irc::Account;
use crate::nick;
use crate::theme;

pub struct Prompt {
    pub network: String,
    channel: String,
    nick: String,
    password: String,
    email: String,
    code: String,
    show_password: bool,
    /// Register a new nick, rather than identify to an existing one.
    new: bool,
    stage: Stage,
    messages: Vec<String>,
}

#[derive(PartialEq)]
enum Stage {
    Form,
    Working,
    NeedsCode,
    Done,
    Failed(String),
}

pub enum Outcome {
    Nothing,
    Close,
    Register {
        account: Account,
        email: String,
        new: bool,
    },
    Confirm(String),
}

impl Prompt {
    /// For `channel` on `network`: identify to `saved` if there is an
    /// account for the network already, else register `nick`.
    pub fn new(network: &str, channel: &str, nick: &str, saved: Option<&Account>) -> Self {
        Self {
            network: network.to_string(),
            channel: channel.to_string(),
            nick: saved.map_or_else(|| nick.to_string(), |a| a.nick.clone()),
            password: saved.map_or_else(random_password, |a| a.password.clone()),
            email: String::new(),
            code: String::new(),
            show_password: saved.is_none(),
            new: saved.is_none(),
            stage: Stage::Form,
            messages: Vec::new(),
        }
    }

    pub fn update(&mut self, update: &AccountUpdate) {
        match update {
            AccountUpdate::Needed { channel } => {
                if !channel.eq_ignore_ascii_case(&self.channel) {
                    self.messages
                        .push(format!("{channel} needs a registered nick too"));
                }
            }
            AccountUpdate::Message(m) => self.messages.push(m.clone()),
            AccountUpdate::Registered => self.messages.push("Registered.".into()),
            AccountUpdate::NeedsCode => self.stage = Stage::NeedsCode,
            AccountUpdate::Identified(_) => self.stage = Stage::Done,
            AccountUpdate::Failed(e) => self.stage = Stage::Failed(e.clone()),
        }
        if self.messages.len() > 50 {
            self.messages.remove(0);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Outcome {
        let mut outcome = Outcome::Nothing;
        let mut open = true;
        dialog("Registered nick needed")
            .id(egui::Id::unique(("account-prompt", &self.network)))
            .open(&mut open)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                outcome = self.contents(ui);
            });
        if !open {
            outcome = Outcome::Close;
        }
        outcome
    }

    fn contents(&mut self, ui: &mut egui::Ui) -> Outcome {
        let mut outcome = Outcome::Nothing;
        let channel = if self.channel.is_empty() {
            "A channel".to_string()
        } else {
            self.channel.clone()
        };
        ui.label(format!(
            "{channel} on {} only lets in nicks registered with NickServ. \
             The download waits until you register one, or identify to one you have.",
            self.network
        ));
        ui.add_space(8.0);

        let editable = matches!(self.stage, Stage::Form | Stage::Failed(_));
        ui.add_enabled_ui(editable, |ui| {
            ui.horizontal(|ui| {
                ui.radio_value(&mut self.new, true, "Register a new nick");
                ui.radio_value(&mut self.new, false, "I already have one");
            });
            ui.add_space(4.0);
            egui::Grid::new("account-form")
                .num_columns(2)
                .spacing([10.0, 8.0])
                .show(ui, |ui| {
                    ui.label("Nick");
                    ui.add(egui::TextEdit::singleline(&mut self.nick).desired_width(200.0));
                    ui.end_row();

                    ui.label("Password");
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.password)
                                .password(!self.show_password)
                                .desired_width(200.0),
                        );
                        if ui
                            .add(
                                if self.show_password {
                                    button(Icon::EyeOff, "Hide")
                                } else {
                                    button(Icon::Eye, "Show")
                                }
                                .small(),
                            )
                            .clicked()
                        {
                            self.show_password = !self.show_password;
                        }
                        if ui
                            .add(button(Icon::Dice, "Randomize").small())
                            .on_hover_text("A new random 16-character password")
                            .clicked()
                        {
                            self.password = random_password();
                            self.show_password = true;
                        }
                        if ui.add(button(Icon::Copy, "Copy").small()).clicked() {
                            ui.ctx().copy_text(self.password.clone());
                        }
                    });
                    ui.end_row();

                    if self.new {
                        ui.label("Email");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.email)
                                .hint_text("you@example.com")
                                .desired_width(200.0),
                        );
                        ui.end_row();
                    }
                });
            if self.new {
                ui.label(
                    RichText::new(
                        "Most networks need an email address and send a code to it \
                         that you then paste here.",
                    )
                    .small()
                    .weak(),
                );
            }
            ui.label(
                RichText::new(
                    "The nick and password are kept in DomLoader's settings on this computer \
                     (not encrypted), so it can identify on its own next time.",
                )
                .small()
                .weak(),
            );
        });
        nick::clean(&mut self.nick);
        self.code.retain(|c| !c.is_whitespace());

        ui.add_space(8.0);
        match &self.stage {
            Stage::Form | Stage::Failed(_) => {
                if let Stage::Failed(e) = &self.stage {
                    ui.colored_label(ui.visuals().error_fg_color, format!("NickServ: {e}"));
                }
                let problem = self.problem();
                ui.horizontal(|ui| {
                    let label = if self.new { "Register" } else { "Identify" };
                    let send = ui.add_enabled(problem.is_none(), button(Icon::User, label));
                    if let Some(p) = &problem {
                        ui.label(RichText::new(*p).small().weak());
                    }
                    if send.clicked() {
                        self.stage = Stage::Working;
                        self.messages.clear();
                        outcome = Outcome::Register {
                            account: Account {
                                nick: self.nick.clone(),
                                password: self.password.clone(),
                            },
                            email: self.email.trim().to_string(),
                            new: self.new,
                        };
                    }
                    if ui.add(button(Icon::Cross, "Not now")).clicked() {
                        outcome = Outcome::Close;
                    }
                });
            }
            Stage::Working => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Waiting for NickServ…");
                    // NickServ may never answer in words this recognises
                    if ui
                        .add(button(Icon::Back, "Back").small())
                        .on_hover_text("Edit the details and send them again")
                        .clicked()
                    {
                        self.stage = Stage::Form;
                    }
                });
            }
            Stage::NeedsCode => {
                ui.label(format!(
                    "NickServ sent a confirmation code to {}. Paste it here:",
                    if self.email.is_empty() {
                        "your email"
                    } else {
                        &self.email
                    }
                ));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.code).desired_width(200.0));
                    if ui
                        .add_enabled(!self.code.is_empty(), button(Icon::Check, "Confirm"))
                        .clicked()
                    {
                        self.stage = Stage::Working;
                        outcome = Outcome::Confirm(self.code.clone());
                    }
                });
            }
            Stage::Done => {
                ui.colored_label(
                    theme::ok_color(ui.visuals()),
                    format!("Identified as {}. The download carries on.", self.nick),
                );
                if ui.add(button(Icon::Cross, "Close")).clicked() {
                    outcome = Outcome::Close;
                }
            }
        }

        if !self.messages.is_empty() {
            ui.add_space(6.0);
            egui::CollapsingHeader::new(RichText::new("NickServ").small())
                .default_open(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(120.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for m in &self.messages {
                                ui.label(RichText::new(m).monospace().small());
                            }
                        });
                });
        }
        outcome
    }

    /// Why the form can't be sent yet.
    fn problem(&self) -> Option<&'static str> {
        if !nick::is_valid(&self.nick) {
            Some("Enter a nick (not starting with a digit or dash)")
        } else if self.password.len() < 6 || self.password.contains(' ') {
            Some("The password needs 6+ characters and no spaces")
        } else if self.new && !self.email.is_empty() && !self.email.contains('@') {
            Some("That email address looks incomplete")
        } else {
            None
        }
    }
}

/// 16 characters from the OS random generator, letters and digits without
/// the look-alikes (0/O, 1/l/I), so it can be read back and typed.
pub fn random_password() -> String {
    use ring::rand::SecureRandom;
    const ALPHABET: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let rng = ring::rand::SystemRandom::new();
    let limit = 256 - 256 % ALPHABET.len();
    let mut out = String::with_capacity(16);
    let mut buf = [0u8; 32];
    while out.len() < 16 {
        if rng.fill(&mut buf).is_err() {
            // no OS randomness: fall back to the nick randomness, still unguessable enough
            buf.iter_mut().for_each(|b| *b = nick::random() as u8);
        }
        // rejection sampling keeps every character equally likely
        for &b in &buf {
            if (b as usize) < limit && out.len() < 16 {
                out.push(ALPHABET[b as usize % ALPHABET.len()] as char);
            }
        }
    }
    out
}

impl App {
    /// Save an identified account, and pass the news on to the dialog, or
    /// open one for a network that newly needs a nick.
    pub(super) fn account_event(&mut self, network: &str, update: &AccountUpdate) {
        if let AccountUpdate::Identified(account) = update {
            self.settings
                .accounts
                .insert(network.to_string(), account.clone());
        }
        match &mut self.prompt {
            Some(prompt) if prompt.network == network => prompt.update(update),
            _ => {
                if let AccountUpdate::Needed { channel } = update {
                    self.open_prompt(network, channel);
                }
            }
        }
    }

    /// Offer the dialog for `network`, or queue it behind the one open.
    pub(super) fn open_prompt(&mut self, network: &str, channel: &str) {
        match &self.prompt {
            Some(p) if p.network == network => {}
            Some(_) => {
                if !self.prompt_queue.iter().any(|(n, _)| n == network) {
                    self.prompt_queue
                        .push((network.to_string(), channel.to_string()));
                }
            }
            None => {
                self.prompt = Some(Prompt::new(
                    network,
                    channel,
                    &self.settings.nick,
                    self.settings.accounts.get(network),
                ));
            }
        }
    }

    pub(super) fn prompt_window(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.prompt.as_mut() else {
            return;
        };
        let network = prompt.network.clone();
        let sent = match prompt.show(ctx) {
            Outcome::Nothing => true,
            Outcome::Register {
                account,
                email,
                new,
            } => self.engine.register(&network, account, email, new),
            Outcome::Confirm(code) => self.engine.confirm(&network, code),
            Outcome::Close => {
                self.prompt = None;
                // the next network still waiting for a nick
                while let Some((network, channel)) = self.prompt_queue.pop() {
                    let waiting = self.engine.transfers.iter().any(|t| {
                        t.hit.network == network && matches!(t.status, Status::NeedsAccount(_))
                    });
                    if waiting {
                        self.open_prompt(&network, &channel);
                        break;
                    }
                }
                true
            }
        };
        // nobody to send it to (the download it was for has ended): say
        // so, rather than wait for NickServ forever
        if !sent {
            if let Some(prompt) = self.prompt.as_mut() {
                prompt.update(&AccountUpdate::Failed(format!(
                    "not connected to {network}: start the download again first"
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_passwords_are_long_varied_and_unambiguous() {
        let a = random_password();
        let b = random_password();
        assert_eq!(a.len(), 16);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(!a.contains(['0', 'O', '1', 'l', 'I']));
    }

    #[test]
    fn a_saved_account_is_offered_for_identifying() {
        let saved = Account {
            nick: "nova123".into(),
            password: "hunter22".into(),
        };
        let p = Prompt::new("irc.example.net", "#chan", "other", Some(&saved));
        assert!(!p.new);
        assert_eq!(
            (p.nick.as_str(), p.password.as_str()),
            ("nova123", "hunter22")
        );
        let p = Prompt::new("irc.example.net", "#chan", "other", None);
        assert!(p.new);
        assert_eq!(p.nick, "other");
        assert_eq!(p.password.len(), 16);
    }
}
