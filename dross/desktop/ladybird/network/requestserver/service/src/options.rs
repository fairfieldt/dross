//! Semantic startup options passed by the original LibWebView launcher.
#[derive(Default, Debug)]
pub struct Options {
    pub certificate: Option<String>,
    pub cache: Option<String>,
    pub site: Option<String>,
    pub resource_map: Option<String>,
    pub cache_mode: Option<i32>,
    pub test_mode: bool,
}
impl Options {
    pub fn parse(&mut self, arguments: impl IntoIterator<Item = String>) -> Result<(), String> {
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            let (name, inline) = argument
                .split_once('=')
                .map_or((argument.as_str(), None), |(name, value)| {
                    (name, Some(value))
                });
            if name == "--test-mode" && inline.is_none() {
                self.test_mode = true;
                continue;
            }
            if !matches!(
                name,
                "--certificate"
                    | "-C"
                    | "--cache-path"
                    | "--site"
                    | "--resource-map"
                    | "--http-disk-cache-mode"
            ) {
                return Err(format!("unsupported native RequestServer argument: {name}"));
            }
            let value = inline
                .map(str::to_owned)
                .or_else(|| arguments.next())
                .ok_or_else(|| format!("missing value for {name}"))?;
            if value.is_empty() || value.contains('\0') {
                return Err(format!("invalid value for {name}"));
            }
            match name {
                "--certificate" | "-C" => {
                    if self.certificate.is_none() {
                        self.certificate = Some(value);
                    }
                }
                "--cache-path" => self.cache = Some(value),
                "--site" => self.site = Some(value),
                "--resource-map" => self.resource_map = Some(value),
                "--http-disk-cache-mode" => {
                    self.cache_mode = Some(match value.as_str() {
                        "disabled" => 0,
                        "enabled" => 1,
                        "testing" => 2,
                        _ => return Err(format!("invalid HTTP disk cache mode: {value}")),
                    })
                }
                _ => unreachable!(),
            }
        }
        if self.mode() != 0 && self.cache.is_none() {
            return Err("disk cache requires --cache-path".into());
        }
        Ok(())
    }
    pub fn mode(&self) -> i32 {
        self.cache_mode.unwrap_or(i32::from(self.cache.is_some()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_launcher_options_preserve_site_and_cache_policy() {
        let mut options = Options::default();
        options
            .parse(
                [
                    "--site",
                    "https://example.test",
                    "--cache-path=/cache/site",
                    "--http-disk-cache-mode",
                    "disabled",
                    "--certificate",
                    "/roots.pem",
                    "-C",
                    "/ignored.pem",
                    "--test-mode",
                    "--resource-map=/mapping.json",
                ]
                .map(str::to_owned),
            )
            .unwrap();
        assert_eq!(options.site.as_deref(), Some("https://example.test"));
        assert_eq!(options.cache.as_deref(), Some("/cache/site"));
        assert_eq!(options.certificate.as_deref(), Some("/roots.pem"));
        assert_eq!(options.resource_map.as_deref(), Some("/mapping.json"));
        assert_eq!(options.mode(), 0);
        assert!(options.test_mode);
    }
    #[test]
    fn invalid_options_fail_before_launch() {
        for args in [
            vec!["--site"],
            vec!["--http-disk-cache-mode", "invalid"],
            vec!["--http-disk-cache-mode", "enabled"],
            vec!["--disable-sandbox"],
            vec!["--test-mode=true"],
        ] {
            assert!(
                Options::default()
                    .parse(args.into_iter().map(str::to_owned))
                    .is_err()
            );
        }
    }
}
