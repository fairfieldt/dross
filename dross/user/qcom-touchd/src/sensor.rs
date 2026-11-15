// SPDX-License-Identifier: GPL-2.0-only
//! The S3706B's RMI4 session over any I2C bus: identity, F12 discovery, the F01 configuration with its seed frame, and
//! the reporting polls. The wire is the one the kernel's session used on both phones (qcom_geni::rmi4): the same
//! reads, the same two F01 writes behind `FixedBus`, a new transport (and so a page select) per step.
use qcom_geni::{
    Error, I2c, Result,
    rmi4::{
        Transport,
        discovery::{self, Discovery, Identity},
        reporting::{FixedBus, Report, Reporting},
    },
};

/// A configured sensor, polled for reports.
pub struct Sensor {
    pub identity: Identity,
    pub discovery: Discovery,
    reporting: Reporting,
}

/// Identity, discovery, configuration: the sensor as `pins::release` left it, fresh from reset. Returns the sensor
/// and its seed report (a complete frame, normally empty). `now` is the monotonic clock in nanoseconds.
pub fn start<B: I2c>(bus: &mut B, mut now: impl FnMut() -> u64) -> Result<(Sensor, Report)> {
    let identity = discovery::identify(bus)?;
    let functions = discovery::retained_functions(&identity.descriptors[..identity.count], &identity.product)?;
    let discovery = discovery::discover(&mut Transport::new(&mut *bus), functions)?;
    let mut reporting = Reporting::prepare(&discovery)?;
    let seed = reporting.configure(&mut Transport::new(FixedBus::configuration(&mut *bus)), || Ok(now()))?;
    Ok((Sensor { identity, discovery, reporting }, seed))
}

impl Sensor {
    /// One poll: F01 status and interrupt status, and the F12 packet when it has one. Any error ends the session.
    pub fn poll<B: I2c>(&mut self, bus: &mut B) -> Result<Report> {
        self.reporting.poll(&mut Transport::new(FixedBus::polling(bus)))
    }
}

/// Whether an error can only mean other hardware (another sensor, another layout), rather than one that a fresh reset
/// might clear: the next run would refuse it the same way.
pub fn permanent(error: Error) -> bool {
    matches!(error, Error::Unsupported)
}
