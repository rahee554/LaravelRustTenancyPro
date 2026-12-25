//! The console's commands (ADR-0013 section 13). They are registered also while the console is
//! off, so it can be set up before it is switched on.

mod check;
mod link;
mod operator;
mod sessions;
mod token;
mod totp;

use laravel::container::Registrar;

pub(crate) fn register(app: &mut Registrar) {
    app.commands()
        .add::<operator::AdminOperator>()
        .add::<totp::AdminTotp>()
        .add::<link::AdminLink>()
        .add::<sessions::AdminSessions>()
        .add::<token::AdminTokenCommand>()
        .add::<check::AdminCheck>();
}
