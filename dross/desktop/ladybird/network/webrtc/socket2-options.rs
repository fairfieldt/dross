impl Socket {
    /// Configure native UDP address reuse before the bind RPC.
    pub fn set_reuse_address(&self, enabled: bool) -> io::Result<()> {
        let mut description = self.description()?;
        if description.ty != Type::DGRAM || description.ready.is_some() {
            return unsupported();
        }
        description.config.reuse_address = Some(enabled);
        Ok(())
    }
    /// Return the configured value; imported sockets have no cached configuration.
    pub fn reuse_address(&self) -> io::Result<bool> {
        self.description()?
            .config
            .reuse_address
            .ok_or_else(|| io::ErrorKind::Unsupported.into())
    }
    /// Apply UDP broadcast permission now, or stage it until binding.
    pub fn set_broadcast(&self, enabled: bool) -> io::Result<()> {
        if let Inner::Owned(description) = &self.inner {
            let mut description = lock(description);
            if description.ty != Type::DGRAM {
                return unsupported();
            }
            if let Some(Ready::Udp(socket)) = &description.ready {
                socket.set_broadcast(enabled)?;
            }
            description.config.broadcast = enabled;
            return Ok(());
        }
        match self.ready()? {
            Ready::Udp(socket) => socket.set_broadcast(enabled),
            _ => unsupported(),
        }
    }
    /// Read the native UDP broadcast option, or the pending configuration.
    pub fn broadcast(&self) -> io::Result<bool> {
        if let Inner::Owned(description) = &self.inner {
            let description = lock(description);
            if description.ty != Type::DGRAM {
                return unsupported();
            }
            if description.ready.is_none() {
                return Ok(description.config.broadcast);
            }
        }
        match self.ready()? {
            Ready::Udp(socket) => socket.broadcast(),
            _ => unsupported(),
        }
    }
    /// Join a multicast group on an interface exposed by the delegated service.
    pub fn join_multicast_v4(&self, group: &Ipv4Addr, interface: &Ipv4Addr) -> io::Result<()> {
        match self.ready()? {
            Ready::Udp(socket) => socket.join_multicast_v4(group, interface),
            _ => unsupported(),
        }
    }
    /// Release an existing native membership; unknown memberships are errors.
    pub fn leave_multicast_v4(&self, group: &Ipv4Addr, interface: &Ipv4Addr) -> io::Result<()> {
        match self.ready()? {
            Ready::Udp(socket) => socket.leave_multicast_v4(group, interface),
            _ => unsupported(),
        }
    }
}
