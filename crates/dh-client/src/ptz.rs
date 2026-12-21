//! Moving cameras. Follows `specs/ptz.md`.

use serde_json::{json, Value};

use crate::{failed, Command, Device, Error};

/// A camera that can be moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ptz {
    /// Counts from 0.
    pub channel: u8,
    pub pan: bool,
    pub tilt: bool,
    pub zoom: bool,
    pub focus: bool,
    object: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Up,
    Down,
    Left,
    Right,
    LeftUp,
    RightUp,
    LeftDown,
    RightDown,
    ZoomIn,
    ZoomOut,
    FocusNear,
    FocusFar,
}

/// The forms of the command. Sources disagree about where the speed goes, and
/// a recorder may accept a form that its camera ignores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// The speed is the second argument.
    Second,
    /// Both arguments.
    Both,
    /// The first argument.
    First,
    /// The command without JSON. It is not answered, and has to be repeated
    /// several times a second while moving.
    Older,
}

impl Motion {
    /// Its name, and the two arguments at a speed from 1 to 8.
    fn command(self, way: Way, speed: u8) -> (&'static str, u32, u32) {
        let speed = speed.clamp(1, 8).into();
        let (name, speed, both) = match self {
            Self::Up => ("Up", speed, false),
            Self::Down => ("Down", speed, false),
            Self::Left => ("Left", speed, false),
            Self::Right => ("Right", speed, false),
            Self::LeftUp => ("LeftUp", speed, true),
            Self::RightUp => ("RightUp", speed, true),
            Self::LeftDown => ("LeftDown", speed, true),
            Self::RightDown => ("RightDown", speed, true),
            Self::ZoomIn => ("ZoomTele", 1, false),
            Self::ZoomOut => ("ZoomWide", 1, false),
            Self::FocusNear => ("FocusNear", 1, false),
            Self::FocusFar => ("FocusFar", 1, false),
        };
        match way {
            _ if both => (name, speed, speed),
            Way::Second => (name, 0, speed),
            Way::First => (name, speed, 0),
            Way::Both | Way::Older => (name, speed, speed),
        }
    }

    /// Whether [`Way::Older`] has this motion.
    pub fn has_older(self) -> bool {
        self.action().is_some()
    }
}

/// Where a camera points, and its zoom and focus. Only for comparing.
#[derive(Debug, Clone, PartialEq)]
pub struct Position(Vec<Value>);

impl Motion {
    /// Its number in the form without JSON, if it has one.
    fn action(self) -> Option<u8> {
        Some(match self {
            Self::Up => 0,
            Self::Down => 1,
            Self::Left => 2,
            Self::Right => 3,
            Self::ZoomIn => 4,
            Self::ZoomOut => 5,
            Self::LeftUp => 0x20,
            Self::RightUp => 0x21,
            Self::LeftDown => 0x22,
            Self::RightDown => 0x23,
            Self::FocusNear | Self::FocusFar => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub index: u32,
    pub name: String,
}

impl Device {
    /// Find out whether a camera can be moved, without moving it.
    pub async fn ptz(&self, channel: u8) -> Result<Option<Ptz>, Error> {
        let params = Some(json!({ "channel": channel }));
        let reply = self.call("ptz.factory.instance", params).await?;
        let Some(object) = reply.object_id().filter(|o| *o > 0) else {
            return Ok(None);
        };
        let method = "ptz.getCurrentProtocolCaps";
        let reply = self.call_object(method, Some(object), None).await?;
        let caps = reply.params.as_ref().and_then(|p| p.get("caps"));
        let can =
            |name: &str| caps.and_then(|c| c.get(name)).and_then(Value::as_bool) == Some(true);
        let ptz = Ptz {
            channel,
            pan: can("Pan"),
            // The device's own spelling.
            tilt: can("Tile") || can("Tilt"),
            zoom: can("Zoom"),
            focus: can("Focus"),
            object,
        };
        if reply.succeeded() && (ptz.pan || ptz.tilt || ptz.zoom || ptz.focus) {
            // Some recorders claim all this for every camera, whatever it is.
            // Only one that can really move knows its position.
            let params = Some(json!({ "channel": channel }));
            let reply = self
                .call_object("ptz.getStatus", Some(object), params)
                .await?;
            let status = reply.params.as_ref().and_then(|p| p.get("status"));
            if reply.succeeded() && status.is_some_and(Value::is_object) {
                return Ok(Some(ptz));
            }
        }
        self.release_ptz(&ptz).await?;
        Ok(None)
    }

    pub async fn release_ptz(&self, ptz: &Ptz) -> Result<(), Error> {
        let object = Some(ptz.object);
        self.call_object("ptz.destroy", object, None)
            .await
            .map(drop)
    }

    async fn ptz_command(
        &self,
        ptz: &Ptz,
        method: &str,
        what: (&str, u32, u32),
    ) -> Result<(), Error> {
        let (code, arg1, arg2) = what;
        let params = json!({ "channel": ptz.channel, "code": code,
            "arg1": arg1, "arg2": arg2, "arg3": 0, "arg4": 0 });
        let reply = self
            .call_object(method, Some(ptz.object), Some(params))
            .await?;
        // A failure without a reason can mean only that it is at its limit.
        match reply.error {
            Some(_) => Err(failed(method, reply)),
            None => Ok(()),
        }
    }

    /// Start moving. The camera moves until [`Self::stop_moving`] is called with
    /// the same motion, speed and way.
    pub async fn start_moving(
        &self,
        ptz: &Ptz,
        motion: Motion,
        speed: u8,
        way: Way,
    ) -> Result<(), Error> {
        if way == Way::Older {
            return self.move_older(ptz, motion, Some(speed)).await;
        }
        let command = motion.command(way, speed);
        self.ptz_command(ptz, "ptz.start", command).await
    }

    pub async fn stop_moving(
        &self,
        ptz: &Ptz,
        motion: Motion,
        speed: u8,
        way: Way,
    ) -> Result<(), Error> {
        if way == Way::Older {
            return self.move_older(ptz, motion, None).await;
        }
        let command = motion.command(way, speed);
        self.ptz_command(ptz, "ptz.stop", command).await
    }

    /// No speed means stop.
    async fn move_older(&self, ptz: &Ptz, motion: Motion, speed: Option<u8>) -> Result<(), Error> {
        let Some(action) = motion.action() else {
            return Ok(());
        };
        let speed = speed.map(|s| s.clamp(1, 8));
        let frame = dh_proto::dvrip::move_camera(ptz.channel, action, speed);
        let commands = self.commands.lock().await;
        let sent = commands.send(Command::Plain(frame)).await;
        sent.map_err(|_| Error::Lost)
    }

    /// Nothing if the camera does not tell.
    pub async fn position(&self, ptz: &Ptz) -> Result<Option<Position>, Error> {
        let params = Some(json!({ "channel": ptz.channel }));
        let method = "ptz.getStatus";
        let reply = self.call_object(method, Some(ptz.object), params).await?;
        let status = reply.params.as_ref().and_then(|p| p.get("status"));
        // The second is the device's own spelling.
        let names = [
            "AbsPosition",
            "Postion",
            "Position",
            "ZoomValue",
            "ZoomMapValue",
        ];
        let names = names.iter().chain(&["Focus", "FocusMapValue"]);
        let found: Vec<Value> = names
            .filter_map(|n| status.and_then(|s| s.get(n)).cloned())
            .collect();
        Ok((!found.is_empty()).then_some(Position(found)))
    }

    /// The positions saved in a camera.
    pub async fn presets(&self, ptz: &Ptz) -> Result<Vec<Preset>, Error> {
        let method = "ptz.getPresets";
        let params = Some(json!({ "channel": ptz.channel }));
        let reply = self.call_object(method, Some(ptz.object), params).await?;
        let list = reply.params.as_ref().and_then(|p| p.get("presets"));
        let preset = |p: &Value| {
            let index = p.get("Index")?.as_u64()?;
            let name = p.get("Name").and_then(Value::as_str).unwrap_or_default();
            Some(Preset {
                index: u32::try_from(index).ok()?,
                name: name.trim().to_owned(),
            })
        };
        let list = list.and_then(Value::as_array).into_iter().flatten();
        Ok(list.filter_map(preset).collect())
    }

    pub async fn go_to_preset(&self, ptz: &Ptz, index: u32) -> Result<(), Error> {
        self.ptz_command(ptz, "ptz.start", ("GotoPreset", 0, index))
            .await
    }
}
