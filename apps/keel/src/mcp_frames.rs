//! Bounded native Design Frames tool schemas. The MCP shim never edits a board.
use keel_proto::design_frames::{PREVIEW_DEFAULT_SIDE, PREVIEW_MAX_SIDE, PREVIEW_MIN_SIDE, TOOLS};
use serde_json::{Value, json};

pub(super) fn tools() -> Value {
    let id = integer();
    let offset = json!({"type":"integer","minimum":0,"description":"Page offset from next_offset"});
    let mut root = style();
    let props = root.as_object_mut().unwrap();
    props.remove("x");
    props.remove("y");
    props.remove("clear_stroke");
    props.insert("children".into(), layers(2));
    let root = object(root, &["name", "width", "height"]);
    let patch = object(style(), &[]);
    let edits = object(json!({"layer_id":id,"patch":patch}), &["layer_id", "patch"]);
    let append = object(json!({"parent_id":id,"children":layers(2)}), &["children"]);
    json!([
        item(
            TOOLS[0],
            "List visible top-level Design Frames with their real IDs and dimensions. Use next_offset for more.",
            object(json!({"offset":offset}), &[])
        ),
        item(
            TOOLS[1],
            "Inspect one visible frame and its named editable descendants. Pass layer_id to inspect just a specific component or layer subtree. Use layer IDs from this result when editing. Use next_offset for more.",
            object(json!({"frame_id":id,"layer_id":id,"offset":offset}), &["frame_id"])
        ),
        item(
            TOOLS[2],
            "Create one native editable frame. Pass only name and dimensions for a blank frame, or pass children to design a complete web page in one undoable operation. No HTML, URLs, files, or code. Call frame_reference afterward to present the result.",
            root
        ),
        item(
            TOOLS[3],
            "Edit an existing visible frame with an atomic patch, descendant patches or appended layers. Use IDs from frame_inspect; locked layers are not writable. No deletion or document replacement.",
            object(
                json!({
                    "frame_id":id, "patch":patch,
                    "edits":{"type":"array","maxItems":128,"items":edits},
                    "append":{"type":"array","maxItems":48,"items":append},
                }),
                &["frame_id"]
            )
        ),
        item(
            TOOLS[4],
            "Queue a clickable tag for this actual frame. Keel shows queued references after the final assistant reply on successful completion. Use the real frame_id after review; do not invent links.",
            object(json!({"frame_id":id}), &["frame_id"])
        ),
        item(
            TOOLS[5],
            "Render one visible frame as a real inline PNG for visual inspection. This read-only call never saves a file, changes the canvas, or opens a tab. Start with the whole page; request a frame-local crop only if details are too small.",
            object(
                json!({
                    "frame_id":id,
                    "crop":object(json!({
                        "x":{"type":"number","minimum":0},
                        "y":{"type":"number","minimum":0},
                        "width":{"type":"number","minimum":1},
                        "height":{"type":"number","minimum":1}
                    }), &["x", "y", "width", "height"]),
                    "max_side":{"type":"integer","minimum":PREVIEW_MIN_SIDE,
                        "maximum":PREVIEW_MAX_SIDE,"default":PREVIEW_DEFAULT_SIDE}
                }),
                &["frame_id"]
            )
        ),
    ])
}

fn integer() -> Value {
    json!({"type":"integer","minimum":1})
}

fn item(name: &str, description: &str, input: Value) -> Value {
    json!({"name":name,"description":description,"inputSchema":input})
}

fn object(props: Value, required: &[&str]) -> Value {
    json!({"type":"object","properties":props,"required":required,"additionalProperties":false})
}

fn style() -> Value {
    let coord = json!({"type":"number","minimum":-1000000,"maximum":1000000,"description":"Design pixels relative to parent; root patch is in board coordinates."});
    let side = json!({"type":"number","minimum":1,"maximum":16384});
    let color =
        json!({"type":"string","description":"Hex color #RRGGBB","pattern":"^#[0-9A-Fa-f]{6}$"});
    json!({
        "name":{
            "type":"string",
            "minLength":1,
            "maxLength":160,
            "description":"Nonblank layer or frame name, at most 160 UTF-8 bytes and no control characters."
        },
        "x":coord,"y":coord, "width":side,"height":side,"fill":color,
        "text":{"type":"string","description":"Literal text (text layers only); at most 4096 UTF-8 bytes.","maxLength":4096},
        "font_size":{"type":"number","minimum":1,"maximum":512},
        "text_align":{"enum":["left","center","right"],"type":"string"},
        "text_weight":{"enum":["regular","semibold","bold"],"type":"string"},
        "radius":{"type":"number","minimum":0,"maximum":16384},
        "opacity":{"type":"number","minimum":0,"maximum":1},
        "stroke":object(json!({"color":color,"width":{"type":"number","minimum":0.01,"maximum":16384}}), &["color","width"]),
        "clear_stroke":{"type":"boolean"},
        "clip":{"type":"boolean"},
        "layout":{"type":"string","enum":["free","horizontal","vertical"]},
        "padding":{"type":"number","minimum":0,"maximum":16384},
        "gap":{"type":"number","minimum":0,"maximum":16384},
    })
}

fn layers(depth: usize) -> Value {
    let mut shape = style();
    let props = shape.as_object_mut().unwrap();
    props.remove("clear_stroke");
    props.insert(
        "kind".into(),
        json!({"type":"string","enum":["frame","rect","text"]}),
    );
    if depth > 0 {
        props.insert("children".into(), layers(depth - 1));
    }
    json!({
        "type":"array",
        "maxItems":128,
        "items":object(shape,&["kind","name","width","height"]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_schema_describes_the_editor_validated_byte_limit() {
        let name = &style()["name"];
        assert_eq!(name["minLength"], 1);
        assert_eq!(name["maxLength"], 160);
        let description = name["description"].as_str().unwrap();
        assert!(description.contains("Nonblank"));
        assert!(description.contains("160 UTF-8 bytes"));
        assert!(description.contains("no control characters"));
    }

    #[test]
    fn providers_discover_only_the_scoped_editable_board_tools() {
        let list = tools();
        let schemas = list.as_array().unwrap();
        assert_eq!(schemas.len(), TOOLS.len());
        for (definition, name) in schemas.iter().zip(TOOLS) {
            assert_eq!(definition["name"], name);
            assert_eq!(definition["inputSchema"]["additionalProperties"], false);
            assert!(definition["inputSchema"]["properties"]["path"].is_null());
            assert!(definition["inputSchema"]["properties"]["code"].is_null());
        }
        let create = &schemas[2]["inputSchema"];
        assert_eq!(create["required"], json!(["name", "width", "height"]));
        assert!(create["properties"]["x"].is_null());
        assert_eq!(schemas[4]["inputSchema"]["required"], json!(["frame_id"]));
        assert_eq!(schemas[1]["inputSchema"]["required"], json!(["frame_id"]));
        assert!(schemas[1]["inputSchema"]["properties"]["layer_id"].is_object());
        assert_eq!(schemas[5]["inputSchema"]["required"], json!(["frame_id"]));
        assert_eq!(
            schemas[5]["inputSchema"]["properties"]["crop"]["required"],
            json!(["x", "y", "width", "height"])
        );
    }
}
