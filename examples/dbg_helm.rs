//! Debug: reproduce the Helm Releases fetch against a context from the CLI.
//! usage: cargo run --release --example dbg_helm -- <context>

use base64::{engine::general_purpose::STANDARD, Engine as _};
use k8s_openapi::api::core::v1::Secret;
use kube::api::{ListParams, ObjectList};
use kube::{Api, Client};
use std::io::Read;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ctx = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: dbg_helm <kubeconfig-context>"))?;
    let kc = kube::config::Kubeconfig::read()?;
    let opts = kube::config::KubeConfigOptions {
        context: Some(ctx.clone()),
        ..Default::default()
    };
    let config = kube::config::Config::from_custom_kubeconfig(kc, &opts).await?;
    let client = Client::try_from(config)?;
    println!("connected to {:?}", client.default_namespace());

    let api: Api<Secret> = Api::all(client);
    let list: ObjectList<Secret> = api
        .list(&ListParams::default().labels("owner=helm"))
        .await?;
    println!("secrets with owner=helm: {}", list.items.len());

    let mut decoded = 0usize;
    for secret in list.items.iter().take(400) {
        let md = &secret.metadata;
        let raw = match secret.data.as_ref().and_then(|d| d.get("release")) {
            Some(r) => r.0.clone(),
            None => {
                if decoded < 3 {
                    println!(
                        "SKIP (no release key): {}/{} keys={:?}",
                        md.namespace.as_deref().unwrap_or("?"),
                        md.name.as_deref().unwrap_or("?"),
                        secret
                            .data
                            .as_ref()
                            .map(|d| d.keys().cloned().collect::<Vec<_>>())
                    );
                }
                continue;
            }
        };
        let gz: Vec<u8> = if raw.starts_with(&[0x1f, 0x8b]) {
            raw.clone()
        } else {
            match STANDARD.decode(std::str::from_utf8(&raw).unwrap_or("")) {
                Ok(b) => b,
                Err(e) => {
                    println!(
                        "DECODE-FAIL b64: {}/{} prefix={:?} err={e}",
                        md.namespace.as_deref().unwrap_or("?"),
                        md.name.as_deref().unwrap_or("?"),
                        &raw[..raw.len().min(12)]
                    );
                    continue;
                }
            }
        };
        let mut decoder = flate2::read::GzDecoder::new(&gz[..]);
        let mut json = String::new();
        match decoder.read_to_string(&mut json) {
            Ok(_) => match serde_json::from_str::<serde_json::Value>(&json) {
                Ok(doc) => {
                    decoded += 1;
                    if decoded <= 3 {
                        println!(
                            "OK {}/{} name={} rev={} status={}",
                            md.namespace.as_deref().unwrap_or("?"),
                            md.name.as_deref().unwrap_or("?"),
                            doc.get("name").and_then(|v| v.as_str()).unwrap_or("?"),
                            doc.get("revision").and_then(|v| v.as_i64()).unwrap_or(-1),
                            doc.get("info")
                                .and_then(|i| i.get("status"))
                                .and_then(|s| s.as_str())
                                .unwrap_or("?")
                        );
                    }
                }
                Err(e) => println!(
                    "JSON-FAIL: {}/{} err={e} prefix={}",
                    md.namespace.as_deref().unwrap_or("?"),
                    md.name.as_deref().unwrap_or("?"),
                    &json[..json.len().min(60)]
                ),
            },
            Err(e) => println!(
                "GZ-FAIL: {}/{} err={e} prefix={:?}",
                md.namespace.as_deref().unwrap_or("?"),
                md.name.as_deref().unwrap_or("?"),
                &gz[..gz.len().min(8)]
            ),
        }
    }
    println!("decoded: {decoded}");
    Ok(())
}
