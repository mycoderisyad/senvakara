//! The front end's entry points: the `impl App` blocks that hand each call
//! to its feature module, grouped by what the user is working with. They add
//! no logic of their own beyond running the work on [`App::rt`].

// Defined before the `mod` lines: a `macro_rules!` macro is only visible to
// modules declared after it.
/// `self.run(...)` over a module function that takes `&Arc<App>` first.
macro_rules! on_rt {
    ($self:ident, $($path:ident)::+ ( $($arg:expr),* )) => {{
        let app = $self.clone();
        $self.run(async move { $($path)::+(&app $(, $arg)*).await }).await
    }};
}

mod android;
mod desktop;
mod files;
mod hosts;
mod keychain;
mod terminal;
mod workflows;
mod workspaces;
