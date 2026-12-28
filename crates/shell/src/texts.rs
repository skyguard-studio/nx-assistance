//! The texts that Windows shows by itself. They are in the file of texts of each
//! application, and the rest of it belongs to its pages.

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
    /// From the text of `es.json`.
    ///
    /// # Panics
    ///
    /// If they are not there.
    pub fn load(file: &str) -> Self {
        serde_json::from_str(file).expect("the texts are valid")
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
    use super::*;

    #[test]
    fn they_are_in_the_files_of_texts() {
        for (file, title) in [
            (
                include_str!("../../../apps/client/src/i18n/es.json"),
                "NX Assistance",
            ),
            (
                include_str!("../../../apps/technician/src/i18n/es.json"),
                "NX Assistance Técnico",
            ),
        ] {
            let texts = Texts::load(file);
            assert_eq!(texts.title, title);
            assert!(texts.native.no_webview.contains("WebView2"));
            assert!(!texts.native.crashed.is_empty());
        }
    }
}
