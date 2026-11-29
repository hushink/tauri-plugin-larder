use tauri::{
  plugin::{Builder, TauriPlugin},
  Manager, Runtime,
};

pub use models::*;

#[cfg(desktop)]
mod desktop;
#[cfg(mobile)]
mod mobile;

mod commands;
mod error;
mod models;

pub use error::{Error, Result};

#[cfg(desktop)]
use desktop::Larder;
#[cfg(mobile)]
use mobile::Larder;

/// Extensions to [`tauri::App`], [`tauri::AppHandle`] and [`tauri::Window`] to access the larder APIs.
pub trait LarderExt<R: Runtime> {
  fn larder(&self) -> &Larder<R>;
}

impl<R: Runtime, T: Manager<R>> crate::LarderExt<R> for T {
  fn larder(&self) -> &Larder<R> {
    self.state::<Larder<R>>().inner()
  }
}

/// Initializes the plugin.
pub fn init<R: Runtime>() -> TauriPlugin<R> {
  Builder::new("larder")
    .invoke_handler(tauri::generate_handler![commands::ping])
    .setup(|app, api| {
      #[cfg(mobile)]
      let larder = mobile::init(app, api)?;
      #[cfg(desktop)]
      let larder = desktop::init(app, api)?;
      app.manage(larder);
      Ok(())
    })
    .build()
}
