//! One bounded native messaging exchange per browser action.
use handover_core::Capability;
use serde_json::{Value, json};
use std::io::{self, Read, Write};

pub async fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut size = [0; 4];
    input.read_exact(&mut size)?;
    let len = u32::from_ne_bytes(size) as usize;
    if len > 65536 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = vec![0; len];
    input.read_exact(&mut data)?;
    drop(input);
    let request = serde_json::from_slice(&data).unwrap_or(Value::Null);
    let response = handle(request).await.unwrap_or_else(
        || json!({"error":"Page sharing unavailable. Check the connection and Handover version."}),
    );
    let payload = response.to_string();
    let mut output = io::stdout().lock();
    output.write_all(&(payload.len() as u32).to_ne_bytes())?;
    output.write_all(payload.as_bytes())?;
    output.flush()
}

async fn handle(request: Value) -> Option<Value> {
    let mut client = super::connected_client().await.ok()?;
    let devices = client.devices().await.ok()?;
    let mut available = devices
        .into_iter()
        .filter(|d| d.connected && d.paired && d.capabilities.contains(&Capability::FileTransfer));
    match request["action"].as_str()? {
        "list" => Some(
            json!({"devices":available.map(|d|json!({"id":d.id,"name":d.name})).collect::<Vec<_>>()}),
        ),
        "send" => {
            let id = request["device"].as_str()?;
            let device = available.find(|d| d.id.as_str() == id)?;
            client
                .continue_page(
                    device.id,
                    request["url"].as_str()?.into(),
                    request["title"].as_str()?.into(),
                )
                .await
                .ok()?;
            Some(json!({"accepted":true}))
        }
        _ => None,
    }
}
