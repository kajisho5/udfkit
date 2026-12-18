//! The machine-readable contract (`udfkit contract --json`), the same
//! document as the Python package's `udfkit.contract.contract()`.

use crate::json::Value;

fn s(v: &str) -> Value {
    Value::str(v)
}

fn obj(items: Vec<(&str, Value)>) -> Value {
    Value::Obj(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|v| s(v)).collect())
}

fn tool(id: &str, writes: bool, description: &str, argv: &[&str]) -> Value {
    obj(vec![
        ("tool_id", s(id)),
        ("kind", s("cli")),
        ("writes_media", Value::Bool(writes)),
        ("mutates_input", Value::Bool(false)),
        ("description", s(description)),
        ("argv", list(argv)),
    ])
}

fn provides(id: &str, tool_id: &str) -> Value {
    obj(vec![("id", s(id)), ("lifecycle", s("EXPERIMENTAL")), ("tool_id", s(tool_id))])
}

pub fn contract() -> Value {
    obj(vec![
        ("skill_id", s("udfkit")),
        ("id", s("udfkit")),
        ("version", s(crate::VERSION)),
        ("contract_version", s("1.0")),
        ("provides", Value::List(vec![
            provides("disc_image.dvd", "udfkit/dvd"),
            provides("disc_image.bluray", "udfkit/bluray"),
            provides("disc_image.info", "udfkit/info"),
            provides("disc_image.verify", "udfkit/verify"),
        ])),
        ("dependencies", Value::List(vec![])),
        ("external_tools", Value::List(vec![])),
        ("not_provided", list(&[
            "authoring the VIDEO_TS or BDMV folder (vtskit, bdmvkit, oncemore)",
            "burning a disc",
            "encoding video",
            "network access of any kind",
        ])),
        ("tools", Value::List(vec![
            tool("udfkit/dvd", true,
                 "Write a DVD-Video image (UDF 1.02 + ISO 9660) of a folder with VIDEO_TS",
                 &["dvd", "<src>", "<image>", "--label", "<NAME>"]),
            tool("udfkit/bluray", true, "Write a Blu-ray image (UDF 2.50) of a folder with BDMV",
                 &["bluray", "<src>", "<image>", "--label", "<NAME>"]),
            tool("udfkit/info", false, "The volume names an image carries, as JSON",
                 &["info", "<image>"]),
            tool("udfkit/verify", false,
                 "Read an image back against the SHA-256 manifest written beside it; names each \
                  file whose bytes changed (exit 1)",
                 &["verify", "<image>", "--json"]),
        ])),
        ("python_api", s("udfkit.dvd.write_image, udfkit.bluray.write_image, \
                          udfkit.info.volume_names, udfkit.manifest.write_manifest, \
                          udfkit.manifest.verify")),
        ("execution", obj(vec![
            ("canonical_invocation", list(&["udfkit", "contract", "--json"])),
            ("network", Value::Bool(false)),
            ("shell", Value::Bool(false)),
        ])),
    ])
}

#[cfg(test)]
mod tests {
    #[test]
    fn same_as_the_committed_file() {
        let committed = include_str!("../../contract/contract.json");
        assert_eq!(format!("{}\n", super::contract().dumps(true)), committed);
    }
}
