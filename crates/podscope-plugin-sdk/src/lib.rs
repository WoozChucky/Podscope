//! Experimental Rust guest SDK. The plugin API is not stable or enabled yet.
//!
//! The host treats every returned value as untrusted and validates it again.
//! This initial contract has no host imports and therefore cannot access
//! Kubernetes, the network, files, shell commands or settings.

pub use podscope_plugin_api::{StatusLevel, UiComponent, UiDocument};
#[doc(hidden)]
pub use serde_json;
#[doc(hidden)]
pub use wit_bindgen;

pub trait Plugin {
    fn render() -> UiDocument;
}

/// Export one no-import `render` component function from a `cdylib`.
/// The inline WIT must stay synchronized with `wit/plugin.wit`.
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ident) => {
        #[cfg(target_arch = "wasm32")]
        mod __podscope_bindings {
            use $crate::wit_bindgen;
            wit_bindgen::generate!({
                runtime_path: "podscope_plugin_sdk::wit_bindgen::rt",
                inline: r#"
                    package podscope:plugin@0.1.0;
                    world plugin {
                        export render: func() -> string;
                    }
                "#,
            });
        }

        #[cfg(target_arch = "wasm32")]
        impl __podscope_bindings::Guest for $plugin {
            fn render() -> String {
                let document = <$plugin as $crate::Plugin>::render();
                $crate::serde_json::to_string(&document)
                    .expect("declarative plugin UI must be serializable")
            }
        }

        #[cfg(target_arch = "wasm32")]
        __podscope_bindings::export!($plugin with_types_in __podscope_bindings);
    };
}
