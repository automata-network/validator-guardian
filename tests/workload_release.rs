use std::fs;
use toml::Value;

const SERVICES: [&str; 3] = ["guardian", "validator", "secure-signer"];
const PLATFORMS: &str = "atakit.attestation.v1.tee.platform-profiles.allowed";

fn manifest(path: &str) -> Value {
    let contents = fs::read_to_string(path).unwrap_or_else(|err| panic!("{path}: {err}"));
    contents
        .parse()
        .unwrap_or_else(|err| panic!("{path}: {err}"))
}

#[test]
fn production_workloads_require_gcp_tdx_and_tpm_storage() {
    let image =
        "0xaef8fc89416f01494ec6534de68d30aab26d7598db8a05967b0ba7d3ecb259d2/automata-linux:v0.4.2";
    for name in SERVICES {
        let config = manifest(&format!("container/{name}/atakit-workload.toml"));
        let workload = &config["workload"];
        assert_eq!(config["format"].as_integer(), Some(18), "{name}");
        assert_eq!(workload["name"].as_str(), Some(name));
        assert_eq!(workload["base-image-mode"].as_str(), Some("whitelist"));
        assert_eq!(workload["base-image"], Value::from(vec![image]));
        assert_eq!(workload["atakit-portal"].as_bool(), Some(true));
        assert_eq!(
            workload
                .get("attributes")
                .and_then(|attrs| attrs.get(PLATFORMS)),
            Some(&Value::from(vec!["gcp-tdx"])),
            "{name} must restrict registration to GCP TDX"
        );

        let data = &workload["storage"]["data"];
        assert_eq!(data["mount-path"].as_str(), Some("/data"));
        assert_eq!(data["access"], Value::from(vec!["read", "write"]));
        assert!(data.get("read-only").is_none());
        let encryption = &config["disks"][data["disk"].as_str().unwrap()]["encryption"];
        assert_eq!(encryption["unlock_method"], Value::from(vec!["tpm"]));
        assert_eq!(
            encryption["bind"],
            Value::from(vec!["platform", "baseimage", "workload"])
        );
    }
}

#[test]
fn emulator_registers_the_production_manifests() {
    let emulator = manifest("atakit-emulator.toml");
    assert_eq!(
        emulator.get("registration").and_then(Value::as_str),
        Some("required")
    );
    let entries = emulator["workloads"].as_array().unwrap();
    assert_eq!(entries.len(), SERVICES.len());
    for name in SERVICES {
        let file = format!("container/{name}/atakit-workload.toml");
        assert!(entries
            .iter()
            .any(|e| e["name"].as_str() == Some(name) && e["file"].as_str() == Some(&file)));
    }
}
