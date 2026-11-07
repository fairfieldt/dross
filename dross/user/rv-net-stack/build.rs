use std::{collections::BTreeSet, env, fs, path::PathBuf};
fn validate(text: &str) {
    let mut keys = BTreeSet::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        assert!(
            !line.starts_with('@'),
            "network config cannot contain handles"
        );
        let (key, value) = line
            .split_once(' ')
            .expect("network config needs key value lines");
        assert!(
            !value.is_empty() && !value.chars().any(char::is_control),
            "invalid network config value"
        );
        assert!(keys.insert(key), "duplicate network config key {key}");
        match key {
            "dhcp-renew-s" => {
                assert!(
                    value.parse::<u32>().expect("invalid dhcp-renew-s") >= 10,
                    "dhcp-renew-s must be at least 10"
                );
            }
            "gateway6" => {
                value.parse::<std::net::Ipv6Addr>().expect("invalid IPv6 address");
            }
            "ip" | "peer-ipv4" | "gateway" => {
                value
                    .parse::<std::net::Ipv4Addr>()
                    .expect("invalid IPv4 address");
            }
            "peer-port" => {
                assert!(
                    value.parse::<u16>().expect("invalid peer-port") != 0,
                    "zero peer-port"
                );
            }
            "prefix" => {
                assert!(
                    value.parse::<u8>().expect("invalid prefix") <= 32,
                    "invalid prefix"
                );
            }
            "run-ms" => {
                assert!(
                    (1000..=900_000).contains(&value.parse::<u64>().expect("invalid run-ms")),
                    "run-ms must be 1000..900000"
                );
            }
            "peer-ipv6" | "peer-ipv6-link" | "transfer-ipv6" => {
                value
                    .parse::<std::net::Ipv6Addr>()
                    .expect("invalid IPv6 address");
            }
            "transfer" => {
                assert!(
                    value.split(',').all(|d| matches!(d, "up" | "down" | "both")),
                    "transfer is a list of up, down and both"
                );
            }
            "transfer-s" => {
                assert!(
                    (1..=800).contains(&value.parse::<u32>().expect("invalid transfer-s")),
                    "transfer-s must be 1..800"
                );
            }
            _ => panic!("unknown network config key {key}"),
        }
    }
    assert_eq!(
        keys.contains("ip"),
        keys.contains("prefix"),
        "static ip and prefix must be supplied together"
    );
}
fn main() {
    println!("cargo:rerun-if-env-changed=DROSS_RV_NET_CONFIG");
    if env::var_os("CARGO_FEATURE_SUPERVISOR").is_none() {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let config = if let Some(path) = env::var_os("DROSS_RV_NET_CONFIG") {
        let path = PathBuf::from(path);
        println!("cargo:rerun-if-changed={}", path.display());
        fs::read_to_string(path).expect("network config file")
    } else {
        String::new()
    };
    validate(&config);
    fs::write(out.join("DROSS_RV_NET_CONFIG"), config).unwrap();
    for name in [
        "DROSS_RV_NETD",
        "DROSS_RV_ETHERNET_DRIVER",
        "DROSS_RV_NET_CLIENT",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
        let path = PathBuf::from(
            env::var_os(name).unwrap_or_else(|| panic!("set {name} to the corresponding RV64 ELF")),
        );
        println!("cargo:rerun-if-changed={}", path.display());
        fs::copy(path, out.join(name)).unwrap();
    }
}
#[cfg(test)]
mod tests {
    use super::validate;
    #[test]
    fn accepts_bounded_dhcp_configuration() {
        validate(
            "peer-ipv4 100.101.45.117\npeer-port 34567\ngateway 192.168.0.212\nrun-ms 60000\n",
        );
    }
    #[test]
    #[should_panic]
    fn rejects_handles() {
        validate("@resource/gem\n");
    }
    #[test]
    #[should_panic]
    fn rejects_unknown_keys() {
        validate("resource/gem 1\n");
    }
    #[test]
    #[should_panic]
    fn rejects_duplicate_keys() {
        validate("peer-port 1\npeer-port 2\n");
    }
    #[test]
    #[should_panic]
    fn rejects_partial_static_address() {
        validate("ip 192.0.2.9\n");
    }
    #[test]
    #[should_panic]
    fn rejects_unbounded_duration() {
        validate("run-ms 9999999999\n");
    }
}
