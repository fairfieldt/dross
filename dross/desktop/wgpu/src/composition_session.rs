//! Private trusted compositor admission. The app carrier and GPU ABI are unchanged.
use dross_rt::{Error, Handle, bootstrap::Bootstrap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Cpu,
    Gpu,
    Verify,
}
impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Verify => "verify",
        }
    }
}
pub struct Admission {
    pub mode: Mode,
    factory: Option<Handle>,
    display: Handle,
    input: Handle,
}
fn one_handle(b: &Bootstrap, name: &str) -> Result<Handle, Error> {
    let mut handles = b.handles.iter().filter(|(n, _)| n == name).map(|(_, h)| *h);
    let h = handles.next().ok_or(Error::NotFound)?;
    if h.0 == 0 || handles.next().is_some() {
        return Err(Error::InvalidArgs);
    }
    Ok(h)
}
fn one_value<'a>(b: &'a Bootstrap, name: &str) -> Result<&'a str, Error> {
    let mut values = b
        .values
        .iter()
        .filter(|(n, _)| n == name)
        .map(|(_, v)| v.as_str());
    let v = values.next().ok_or(Error::NotFound)?;
    if values.next().is_some() {
        return Err(Error::InvalidArgs);
    }
    Ok(v)
}
impl Admission {
    pub fn read(b: &Bootstrap) -> Result<Self, Error> {
        let mode = match one_value(b, "mode")? {
            "cpu" => Mode::Cpu,
            "gpu" => Mode::Gpu,
            "verify" => Mode::Verify,
            _ => return Err(Error::InvalidArgs),
        };
        if b.handles.iter().any(|(n, _)| n == "gpu") {
            return Err(Error::InvalidArgs);
        }
        let factory = match mode {
            Mode::Cpu => {
                if b.handles.iter().any(|(n, _)| n == "factory") {
                    return Err(Error::InvalidArgs);
                }
                None
            }
            _ => Some(one_handle(b, "factory")?),
        };
        for key in ["module/windowd", "module/client", "display", "input"] {
            one_handle(b, key)?;
        }
        let number = |key| {
            one_value(b, key)?
                .parse::<u64>()
                .map_err(|_| Error::InvalidArgs)
        };
        let (width, height, stride) = (number("width")?, number("height")?, number("stride")?);
        if !(320..=4096).contains(&width) || !(240..=4096).contains(&height) || stride < width {
            return Err(Error::InvalidArgs);
        }
        if !matches!(one_value(b, "format")?, "bgr" | "rgb" | "x2r10g10b10") {
            return Err(Error::InvalidArgs);
        }
        for key in ["offset", "boot-epoch"] {
            if b.values.iter().any(|(n, _)| n == key) {
                let value = number(key)?;
                if key == "offset" && value % 4 != 0 {
                    return Err(Error::InvalidArgs);
                }
            }
        }
        if b.values
            .iter()
            .any(|(n, _)| n == "rotation" || n == "scale")
        {
            return Err(Error::InvalidArgs);
        }
        Ok(Self {
            mode,
            factory,
            display: one_handle(b, "display")?,
            input: one_handle(b, "input")?,
        })
    }
    pub fn windowd_handles(
        &self,
        server: Handle,
        lifetime: Handle,
        renderer: Option<Handle>,
    ) -> Result<Vec<(&'static str, Handle)>, Error> {
        if renderer.is_some() != (self.mode != Mode::Cpu) {
            return Err(Error::InvalidArgs);
        }
        let mut handles = vec![
            ("display", self.display),
            ("input", self.input),
            ("client/workload", server),
            ("control", lifetime),
        ];
        if let Some(renderer) = renderer {
            if renderer.0 == 0
                || Some(renderer) == self.factory
                || handles.iter().any(|(_, h)| *h == renderer)
            {
                return Err(Error::InvalidArgs);
            }
            handles.push(("gpu", renderer));
        }
        Ok(handles)
    }
    /// Exactly one attempt through the existing factory CONNECT boundary.
    /// Caller immediately owns the returned endpoint and moves it only to windowd.
    pub fn renderer<T>(
        &self,
        mut connect: impl FnMut(Handle) -> Result<T, Error>,
    ) -> Result<Option<T>, Error> {
        self.factory.map(&mut connect).transpose()
    }
}

pub fn check_child(b: &Bootstrap, expected: Mode) -> Result<(), Error> {
    if one_value(b, "composition-mode")? != expected.name()
        || b.handles.iter().any(|(n, _)| n == "factory")
    {
        return Err(Error::InvalidArgs);
    }
    match expected {
        Mode::Cpu => {
            if b.handles.iter().any(|(n, _)| n == "gpu") {
                return Err(Error::InvalidArgs);
            }
        }
        _ => {
            one_handle(b, "gpu")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn boot(mode: &str) -> Bootstrap {
        Bootstrap {
            handles: vec![
                ("module/windowd".into(), Handle(1)),
                ("module/client".into(), Handle(2)),
                ("display".into(), Handle(3)),
                ("input".into(), Handle(4)),
            ],
            values: vec![
                ("mode".into(), mode.into()),
                ("width".into(), "1280".into()),
                ("height".into(), "800".into()),
                ("stride".into(), "1280".into()),
                ("format".into(), "x2r10g10b10".into()),
            ],
        }
    }
    #[test]
    fn cpu_never_connects_and_refuses_any_gpu_authority() {
        let b = boot("cpu");
        let a = Admission::read(&b).unwrap();
        assert_eq!(
            a.renderer::<Handle>(|_| panic!("CPU must not CONNECT"))
                .unwrap(),
            None
        );
        for key in ["factory", "gpu"] {
            let mut b = boot("cpu");
            b.handles.push((key.into(), Handle(9)));
            assert!(Admission::read(&b).is_err());
        }
    }
    #[test]
    fn gpu_and_verify_connect_exactly_once_to_supplied_factory() {
        for mode in ["gpu", "verify"] {
            let mut b = boot(mode);
            b.handles.push(("factory".into(), Handle(9)));
            let a = Admission::read(&b).unwrap();
            let mut calls = Vec::new();
            assert_eq!(
                a.renderer(|h| {
                    calls.push(h);
                    Ok(Handle(10))
                })
                .unwrap(),
                Some(Handle(10))
            );
            assert_eq!(calls, [Handle(9)]);
            assert_eq!(a.mode.name(), mode);
        }
    }
    #[test]
    fn ambiguous_or_missing_admission_fails_before_connect() {
        let mut cases = vec![boot("gpu"), boot("other")];
        let mut b = boot("gpu");
        b.handles
            .extend([("factory".into(), Handle(9)), ("gpu".into(), Handle(10))]);
        cases.push(b);
        let mut b = boot("gpu");
        b.handles.extend([
            ("factory".into(), Handle(9)),
            ("factory".into(), Handle(10)),
        ]);
        cases.push(b);
        let mut b = boot("cpu");
        b.values.push(("mode".into(), "gpu".into()));
        cases.push(b);
        let mut b = boot("cpu");
        b.handles.push(("display".into(), Handle(5)));
        cases.push(b);
        let mut b = boot("cpu");
        b.values.push(("stride".into(), "1".into()));
        cases.push(b);
        for b in cases {
            assert!(Admission::read(&b).is_err());
        }
    }
    #[test]
    fn child_allowlist_contains_only_inherited_display_seat_lifetime_and_fresh_renderer() {
        let mut b = boot("gpu");
        b.handles.push(("factory".into(), Handle(9)));
        let a = Admission::read(&b).unwrap();
        let handles = a
            .windowd_handles(Handle(20), Handle(21), Some(Handle(10)))
            .unwrap();
        assert_eq!(
            handles,
            [
                ("display", Handle(3)),
                ("input", Handle(4)),
                ("client/workload", Handle(20)),
                ("control", Handle(21)),
                ("gpu", Handle(10))
            ]
        );
        assert!(
            !handles
                .iter()
                .any(|(name, h)| *name == "factory" || *h == Handle(9))
        );
        assert!(
            a.windowd_handles(Handle(20), Handle(21), Some(Handle(9)))
                .is_err()
        );
        assert!(a.windowd_handles(Handle(20), Handle(21), None).is_err());
        let cpu = Admission::read(&boot("cpu")).unwrap();
        assert!(
            cpu.windowd_handles(Handle(20), Handle(21), Some(Handle(10)))
                .is_err()
        );
        assert_eq!(
            cpu.windowd_handles(Handle(20), Handle(21), None)
                .unwrap()
                .len(),
            4
        );
    }
    #[test]
    fn wrong_child_image_mode_factory_or_ambiguous_renderer_fails_before_admission() {
        let mut child = Bootstrap {
            handles: vec![("gpu".into(), Handle(10))],
            values: vec![("composition-mode".into(), "gpu".into())],
        };
        assert!(check_child(&child, Mode::Gpu).is_ok());
        assert!(check_child(&child, Mode::Cpu).is_err());
        assert!(check_child(&child, Mode::Verify).is_err());
        child.handles.push(("factory".into(), Handle(9)));
        assert!(check_child(&child, Mode::Gpu).is_err());
        child.handles.pop();
        child.handles.push(("gpu".into(), Handle(11)));
        assert!(check_child(&child, Mode::Gpu).is_err());
    }
    #[test]
    fn connect_failure_is_returned_without_retry_or_fallback() {
        let mut b = boot("gpu");
        b.handles.push(("factory".into(), Handle(9)));
        let a = Admission::read(&b).unwrap();
        let mut calls = 0;
        assert_eq!(
            a.renderer::<Handle>(|_| {
                calls += 1;
                Err(Error::PeerClosed)
            }),
            Err(Error::PeerClosed)
        );
        assert_eq!(calls, 1);
    }
}
