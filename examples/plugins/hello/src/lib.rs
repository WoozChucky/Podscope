use podscope_plugin_sdk::{Plugin, StatusLevel, UiComponent, UiDocument};

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
struct HelloPlugin;

impl Plugin for HelloPlugin {
    fn render() -> UiDocument {
        UiDocument {
            components: vec![
                UiComponent::Text {
                    text: "Hello from a Podscope plugin.".into(),
                },
                UiComponent::Status {
                    label: "No permissions requested".into(),
                    level: StatusLevel::Neutral,
                },
            ],
        }
    }
}

podscope_plugin_sdk::export_plugin!(HelloPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_document_passes_host_validation() {
        assert!(HelloPlugin::render().validate().is_ok());
    }
}
