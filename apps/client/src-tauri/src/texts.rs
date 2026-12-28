//! The texts that Windows shows by itself. The rest belong to the pages.

use serde::Deserialize;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::core::HSTRING;

#[derive(Deserialize)]
pub struct Texts {
    pub title: String,
    pub native: Native,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Native {
    pub no_webview: String,
    pub crashed: String,
}

impl Texts {
    pub fn load() -> Self {
        serde_json::from_str(include_str!("../../src/i18n/es.json")).expect("the texts are valid")
    }

    /// Shows one of them, and waits for the person to read it.
    pub fn tell(&self, text: &str) {
        let (text, title) = (HSTRING::from(text), HSTRING::from(&self.title));
        // SAFETY: both texts outlive the call.
        unsafe {
            MessageBoxW(None, &text, &title, MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn they_are_in_the_file_of_texts() {
        let texts = super::Texts::load();
        assert_eq!(texts.title, "NX Assistance");
        assert!(texts.native.no_webview.contains("WebView2"));
        assert!(!texts.native.crashed.is_empty());
    }
}
