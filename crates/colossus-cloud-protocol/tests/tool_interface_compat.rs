//! Wire compatibility against the released connector and controller handshake shapes.

use colossus_cloud_protocol::v1alpha1::RuntimeHello;
use prost::Message;

#[derive(Clone, PartialEq, Message)]
struct LegacyWelcome {
    #[prost(uint32, tag = "1")]
    protocol_major: u32,
    #[prost(string, tag = "2")]
    connection_id: String,
}

#[test]
fn an_older_controller_never_negotiates_non_direct_readback() {
    use colossus_cloud_protocol::v1alpha1::ConnectionWelcome;
    let old = LegacyWelcome {
        protocol_major: 1,
        connection_id: "live".into(),
    };
    let mut new = ConnectionWelcome::decode(&*old.encode_to_vec()).unwrap();
    assert!(!new.tool_interface_readback);
    new.tool_interface_readback = true;
    assert_eq!(LegacyWelcome::decode(&*new.encode_to_vec()).unwrap(), old);
}

/// The released binary knew tags one through six. Keep this independent of
/// the generated current schema to exercise both protobuf decoding directions.
#[derive(Clone, PartialEq, Message)]
struct LegacyHello {
    #[prost(uint32, tag = "1")]
    protocol_major: u32,
    #[prost(string, tag = "2")]
    node_id: String,
    #[prost(string, tag = "3")]
    instance_id: String,
    #[prost(string, repeated, tag = "4")]
    capabilities: Vec<String>,
    #[prost(string, tag = "5")]
    project_id: String,
    #[prost(bytes = "vec", tag = "6")]
    inventory_json: Vec<u8>,
}

#[test]
fn old_and_new_hellos_preserve_all_legacy_fields_and_strict_inventory() {
    let old = LegacyHello {
        protocol_major: 1,
        node_id: "node".into(),
        instance_id: "instance".into(),
        capabilities: vec!["runtime.resources.v1".into()],
        project_id: "project".into(),
        inventory_json: br#"{"host_id":"host","host_label":"Node","platform":"linux","deployment_kind":"cli","workspace_id":"workspace","workspace_label":"Repo","sharing":"cloud_owned"}"#.to_vec(),
    };
    let mut new = RuntimeHello::decode(&*old.encode_to_vec()).unwrap();
    assert!(new.tool_interface_profiles_json.is_empty());
    assert!(new.model_interface_support_json.is_empty());
    colossus_cloud_protocol::decode::<colossus_cloud_protocol::RuntimeInventory>(
        &new.inventory_json,
    )
    .unwrap()
    .validate()
    .unwrap();
    new.tool_interface_profiles_json = br#"[{"role":"primary"}]"#.to_vec();
    new.model_interface_support_json =
        br#"{"model_tool_calls":{"selected":true},"role_interfaces":{}}"#.to_vec();
    assert_eq!(LegacyHello::decode(&*new.encode_to_vec()).unwrap(), old);
}
