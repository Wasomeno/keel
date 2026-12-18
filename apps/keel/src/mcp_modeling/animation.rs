//! Attach a rigid animation to Sculta's static GLB. Pose previews use the
//! same tracks on a disposable Sculta runtime, never the saved geometry.
use super::{MAX_PREVIEW_BYTES, Value, json};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Clip {
    duration: f64,
    #[serde(default, rename = "loop")]
    looping: bool,
    tracks: Vec<Track>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Track {
    target: String,
    property: String,
    axis: String,
    values: Vec<f64>,
    #[serde(default)]
    pivot: [f64; 3],
    #[serde(default)]
    easing: Option<String>,
}

pub(super) fn schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["duration","tracks"],"properties":{
        "duration":{"type":"number","minimum":0.05,"maximum":600},
        "loop":{"type":"boolean"},
        "tracks":{"type":"array","maxItems":64,"items":{"type":"object","additionalProperties":false,
            "required":["target","property","axis","values"],"properties":{
                "target":{"type":"string","description":"Exact named Sculta part"},
                "property":{"enum":["rotation","translation"]},
                "axis":{"enum":["x","y","z"]},
                "values":{"type":"array","items":{"type":"number"},"minItems":2,"maxItems":64,"description":"Evenly spaced offsets in degrees or scene units"},
                "pivot":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3,"description":"Rotation center in Sculta world coordinates, default origin"},
                "easing":{"enum":["linear","ease-in-out"]}
            }}}
    }})
}

impl Clip {
    pub(super) fn parse(args: &Value) -> Result<Option<Self>, String> {
        let clip: Self =
            serde_json::from_value(args.clone()).map_err(|e| format!("Invalid animation: {e}"))?;
        if !(0.05..=600.).contains(&clip.duration) || clip.tracks.len() > 64 {
            return Err("Choose 0.05–600 seconds and at most 64 tracks.".into());
        }
        for t in &clip.tracks {
            if !t.target.starts_with(|c: char| c.is_ascii_alphabetic())
                || !t
                    .target
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                || t.target.len() > 128
                || !matches!(t.property.as_str(), "rotation" | "translation")
                || !matches!(t.axis.as_str(), "x" | "y" | "z")
                || !matches!(t.easing.as_deref(), None | Some("linear" | "ease-in-out"))
                || !(2..=64).contains(&t.values.len())
                || t.values
                    .iter()
                    .chain(&t.pivot)
                    .any(|v| !v.is_finite() || v.abs() > 1e7)
                || (t.property == "rotation" && t.values.iter().any(|v| v.abs() > 36000.))
                || (t.property == "translation" && t.pivot != [0.; 3])
            {
                return Err("Check the part identifier, axis, easing and 2–64 key values. Only rotation accepts a pivot (±36000° maximum rotation).".into());
            }
        }
        Ok((!clip.tracks.is_empty()).then_some(clip))
    }

    pub(super) fn pose(&self, time: f64) -> Result<String, String> {
        if !(0.0..=self.duration).contains(&time) {
            return Err(format!(
                "Choose a preview time from 0 to {} seconds.",
                self.duration
            ));
        }
        let mut code = String::new();
        for t in &self.tracks {
            let [x, y, z] = t.pivot;
            let [a, b, c] = t.vector(t.sample(time / self.duration));
            let op = if t.property == "rotation" {
                format!(
                    "move({:.12},{:.12},{:.12}) | rot({a:.12},{b:.12},{c:.12}) | move({x:.12},{y:.12},{z:.12})",
                    -x, -y, -z
                )
            } else {
                format!("move({a:.12},{b:.12},{c:.12})")
            };
            code.push_str(&format!("{0} = {0} | {op}\n", t.target));
        }
        Ok(code)
    }

    fn add_tracks(&self, glb: &mut Glb) -> Result<(), String> {
        let scale = match glb.doc["asset"]["extras"]["sculta_unit"].as_str() {
            Some("mm") => 0.001,
            Some("cm") => 0.01,
            Some("um") => 0.000001,
            Some("in") => 0.0254,
            Some("ft") => 0.3048,
            None | Some("m") => 1.,
            _ => return Err("Unknown Sculta length unit.".into()),
        };
        let mut channels = vec![];
        let mut samplers = vec![];
        for (index, t) in self.tracks.iter().enumerate() {
            let node = glb.wrap(t, scale, index)?;
            let rotation = t.property == "rotation";
            let mut times = Vec::new();
            let mut data = Vec::new();
            // Keep quaternion steps shorter than a half turn, even for
            // multiple revolutions. Include every original key exactly.
            let segments = t.values.len() - 1;
            for (i, pair) in t.values.windows(2).enumerate() {
                let subdivisions = if rotation {
                    ((pair[1] - pair[0]).abs() / 90.).ceil() as usize
                } else {
                    1
                };
                let steps = if t.smooth() {
                    (subdivisions * 2).max(32)
                } else {
                    subdivisions.max(1)
                };
                if times.len() + steps > 8192 {
                    return Err("Too many turns in a track. Split or shorten the animation.".into());
                }
                for j in 0..=steps {
                    if i > 0 && j == 0 {
                        continue;
                    }
                    let u = (i as f64 + j as f64 / steps as f64) / segments as f64;
                    let time = (u * self.duration) as f32;
                    if times.last().is_some_and(|prev| *prev >= time) {
                        return Err("Animation keys are too close together.".into());
                    }
                    times.push(time);
                    let value = t.sample(u);
                    if rotation {
                        let (sin, cos) = (value.to_radians() * 0.5).sin_cos();
                        data.extend(y_up(t.vector(sin), 1.));
                        data.push(cos);
                    } else {
                        data.extend(y_up(t.vector(value), scale));
                    }
                }
            }
            let input = glb.accessor(&times, 1);
            let output = glb.accessor(
                &data.iter().map(|n| *n as f32).collect::<Vec<_>>(),
                if rotation { 4 } else { 3 },
            );
            samplers.push(json!({"input":input,"output":output,"interpolation":"LINEAR"}));
            channels.push(json!({"sampler":index,"target":{"node":node,"path":t.property}}));
        }
        glb.doc["animations"] = json!([{"name":"Keel","channels":channels,"samplers":samplers}]);
        glb.doc["scenes"][0]["extras"]["keelLoop"] = json!(self.looping);
        Ok(())
    }
}

impl Track {
    fn smooth(&self) -> bool {
        self.easing.as_deref() == Some("ease-in-out")
    }
    fn sample(&self, u: f64) -> f64 {
        let pos = u * (self.values.len() - 1) as f64;
        let i = (pos.floor() as usize).min(self.values.len() - 2);
        let mut f = pos - i as f64;
        if self.smooth() {
            f = f * f * (3. - 2. * f);
        }
        self.values[i] + (self.values[i + 1] - self.values[i]) * f
    }
    fn vector(&self, v: f64) -> [f64; 3] {
        match self.axis.as_str() {
            "x" => [v, 0., 0.],
            "y" => [0., v, 0.],
            _ => [0., 0., v],
        }
    }
}

fn y_up([x, y, z]: [f64; 3], scale: f64) -> [f64; 3] {
    [x * scale, z * scale, -y * scale]
}

pub(super) fn bake(
    bytes: &[u8],
    clip: Option<&Clip>,
    environment: Option<&Value>,
) -> Result<Vec<u8>, String> {
    let mut glb = Glb::read(bytes)?;
    if let Some(clip) = clip {
        clip.add_tracks(&mut glb)?;
    }
    if let Some(settings) = environment {
        glb.doc["scenes"][0]["extras"]["keelEnvironment"] = settings.clone();
    }
    glb.finish()
}

// Only used with the freshly generated, single-buffer Sculta GLB.
struct Glb {
    doc: Value,
    bin: Vec<u8>,
}
impl Glb {
    fn read(bytes: &[u8]) -> Result<Self, String> {
        let err = "Invalid Sculta GLB.";
        if !bytes.starts_with(b"glTF\x02\x00\x00\x00")
            || bytes.len() < 28
            || bytes.len() as u64 > MAX_PREVIEW_BYTES
        {
            return Err(err.into());
        }
        let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        if bytes.get(end + 4..end + 8) != Some(b"BIN\0") {
            return Err(err.into());
        }
        let doc: Value = serde_json::from_slice(&bytes[20..end]).map_err(|_| err)?;
        for key in ["nodes", "accessors", "bufferViews", "buffers", "scenes"] {
            if !doc[key].as_array().is_some_and(|a| !a.is_empty()) {
                return Err(err.into());
            }
        }
        Ok(Self {
            doc,
            bin: bytes[end + 8..].to_vec(),
        })
    }

    // Add an animated parent without disturbing the original mesh, materials
    // or Sculta group pivots. Each successive track wraps the previous one.
    fn wrap(&mut self, t: &Track, scale: f64, index: usize) -> Result<usize, String> {
        let nodes = self.doc["nodes"].as_array().unwrap();
        let matches: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n["name"] == t.target && n["mesh"].is_number())
            .map(|(i, _)| i)
            .collect();
        let [mut child] = matches[..] else {
            return Err(format!(
                "Expected one mesh named '{}'. Inspect the scene and use a unique part name.",
                t.target
            ));
        };
        let mut parent = None;
        let mut origin = [0.; 3];
        let mut current = child;
        while let Some((i, n)) = nodes.iter().enumerate().find(|(_, n)| {
            n["children"]
                .as_array()
                .is_some_and(|a| a.contains(&json!(current)))
        }) {
            if n["extras"]["keelTrack"] == true {
                child = i;
            } else {
                parent.get_or_insert(i);
                if !n["matrix"].is_null() || !n["rotation"].is_null() || !n["scale"].is_null() {
                    return Err("Use a part outside transformed groups.".into());
                }
                for k in 0..3 {
                    origin[k] += n["translation"][k].as_f64().unwrap_or(0.);
                }
            }
            current = i;
        }
        let pivot = y_up(t.pivot, scale);
        let offset: [f64; 3] = std::array::from_fn(|k| pivot[k] - origin[k]);
        let mut wrapper = json!({"name":format!("KeelMotion_{index}"),"children":[child],"extras":{"keelTrack":true}});
        let id = nodes.len();
        if t.property == "rotation" {
            // Bind pose of a preceding animated translation must stay intact.
            let spacer = json!({"extras":{"keelTrack":true},"children":[child],"translation":offset.map(|v| -v)});
            self.doc["nodes"].as_array_mut().unwrap().push(spacer);
            wrapper["children"] = json!([id]);
            wrapper["translation"] = json!(offset);
        }
        let id = self.doc["nodes"].as_array().unwrap().len();
        let siblings = match parent {
            Some(i) => &mut self.doc["nodes"][i]["children"],
            None => &mut self.doc["scenes"][0]["nodes"],
        };
        *siblings
            .as_array_mut()
            .and_then(|a| a.iter_mut().find(|v| **v == child))
            .ok_or("Missing GLB parent.")? = json!(id);
        self.doc["nodes"].as_array_mut().unwrap().push(wrapper);
        Ok(id)
    }

    fn accessor(&mut self, values: &[f32], width: usize) -> usize {
        let views = self.doc["bufferViews"].as_array_mut().unwrap();
        let view = views.len();
        views.push(json!({"buffer":0,"byteOffset":self.bin.len(),"byteLength":values.len()*4}));
        self.bin.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        let accessors = self.doc["accessors"].as_array_mut().unwrap();
        let index = accessors.len();
        let mut accessor = json!({"bufferView":view,"componentType":5126,"count":values.len()/width,"type":match width {1=>"SCALAR",3=>"VEC3",_=>"VEC4"}});
        if width == 1 {
            accessor["min"] = json!([0]);
            accessor["max"] = json!([values.last()]);
        }
        accessors.push(accessor);
        index
    }
    fn finish(mut self) -> Result<Vec<u8>, String> {
        self.doc["buffers"][0]["byteLength"] = json!(self.bin.len());
        let mut doc = serde_json::to_vec(&self.doc).map_err(|e| e.to_string())?;
        while doc.len() % 4 != 0 {
            doc.push(b' ');
        }
        let len = 28 + doc.len() + self.bin.len();
        if len as u64 > MAX_PREVIEW_BYTES {
            return Err("Animated GLB exceeds the preview limit.".into());
        }
        let mut out = Vec::with_capacity(len);
        out.extend(b"glTF\x02\x00\x00\x00");
        out.extend((len as u32).to_le_bytes());
        out.extend((doc.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(doc);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        Ok(out)
    }
}
