//! The sizes that cameras are set to record in.

use serde_json::{json, Value};

use crate::{Device, Error};

impl Device {
    /// The size of each camera's main stream. Substreams are often squeezed, so
    /// this tells the true shape of the picture. The names are those of the
    /// vendor's public HTTP interface.
    pub async fn main_sizes(&self) -> Result<Vec<Option<(u32, u32)>>, Error> {
        let params = Some(json!({ "name": "Encode" }));
        let reply = self.call("configManager.getConfig", params).await?;
        let table = reply.params.as_ref().and_then(|p| p.get("table"));
        let size = |camera: &Value| {
            let video = camera.pointer("/MainFormat/0/Video")?;
            let side = |name: &str| {
                let n = u32::try_from(video.get(name)?.as_u64()?).ok()?;
                (16..=16384).contains(&n).then_some(n)
            };
            Some((side("Width")?, side("Height")?))
        };
        Ok(match table {
            Some(Value::Array(cameras)) => cameras.iter().map(size).collect(),
            Some(camera) => vec![size(camera)],
            None => Vec::new(),
        })
    }
}
