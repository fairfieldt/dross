//! Gaol's path-based API has no delegated image or native launch-policy input.
//!
//! These types preserve its interface while rejecting every launch/activation
//! before side effects. Capability-backed native process launch is a separate
//! API; its existence does not make a path/profile request enforceable here.

use profile::{self, OperationSupport, OperationSupportLevel, Profile};
use sandbox::{ChildSandboxMethods, Command, SandboxMethods};
use std::io;

pub mod process;

#[derive(Clone, Debug)]
pub enum Operation {}

impl OperationSupport for profile::Operation {
    fn support(&self) -> OperationSupportLevel {
        // A path or address pattern is not a delegated capability. Reject it
        // during Profile::new rather than claiming a restriction was applied.
        OperationSupportLevel::CannotBeAllowedPrecisely
    }
}

pub struct Sandbox {
    profile: Profile,
}

impl Sandbox {
    pub fn new(profile: Profile) -> Sandbox {
        Sandbox { profile: profile }
    }
}

impl SandboxMethods for Sandbox {
    fn profile(&self) -> &Profile {
        &self.profile
    }

    fn start(&self, _command: &mut Command) -> io::Result<process::Process> {
        Err(process::unsupported())
    }
}

pub struct ChildSandbox {
    _profile: Profile,
}

impl ChildSandbox {
    pub fn new(profile: Profile) -> ChildSandbox {
        ChildSandbox { _profile: profile }
    }
}

impl ChildSandboxMethods for ChildSandbox {
    fn activate(&self) -> Result<(), ()> {
        // This trait cannot return an io::Error, but must never report success
        // without an actual native restriction/policy transition.
        Err(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use profile::{AddressPattern, Operation, PathPattern};
    use std::path::PathBuf;

    #[test]
    fn path_and_address_profiles_are_rejected() {
        for operation in vec![
            Operation::FileReadAll(PathPattern::Literal(PathBuf::from("/image"))),
            Operation::FileReadAll(PathPattern::Subpath(PathBuf::from("/files"))),
            Operation::FileReadMetadata(PathPattern::Literal(PathBuf::from("/image"))),
            Operation::NetworkOutbound(AddressPattern::All),
            Operation::NetworkOutbound(AddressPattern::Tcp(443)),
            Operation::NetworkOutbound(AddressPattern::LocalSocket(PathBuf::from("/socket"))),
            Operation::SystemInfoRead,
        ] {
            assert_eq!(
                operation.support(),
                OperationSupportLevel::CannotBeAllowedPrecisely
            );
            assert!(Profile::new(vec![operation]).is_err());
        }
    }

    #[test]
    fn empty_profile_does_not_claim_launch_or_activation() {
        let profile = Profile::new(Vec::new()).unwrap();
        let sandbox = Sandbox::new(profile.clone());
        assert!(sandbox.profile().allowed_operations().is_empty());
        let mut command = Command::new("/not-a-delegated-native-image");
        for result in [
            sandbox.start(&mut command),
            command.spawn(),
            process::spawn(&command),
        ] {
            assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Unsupported);
        }
        assert_eq!(process::exec(&command).kind(), io::ErrorKind::Unsupported);
        assert!(ChildSandbox::new(profile).activate().is_err());
    }

    #[cfg(target_os = "dross")]
    #[test]
    fn current_image_requires_a_delegated_authority() {
        assert_eq!(
            Command::me().err().unwrap().kind(),
            io::ErrorKind::Unsupported
        );
    }
}
