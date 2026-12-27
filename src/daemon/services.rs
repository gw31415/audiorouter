//! Automatic ownership belongs to the GUI resident, never to discovery.
use super::*;

// Only selection participates in the routing protection handshake. Other
// services have their own serial workers and never see that profile's state.
pub(super) struct Hosts {
    request_id: Option<String>,
    devices: std::collections::BTreeMap<String, ServiceHost>,
}
impl Default for Hosts {
    fn default() -> Self {
        let mut hosts = Self {
            request_id: None,
            devices: Default::default(),
        };
        for &id in crate::distribution::SELECTION_ROLES {
            hosts
                .devices
                .insert(id.into(), ServiceHost::device(id, true));
        }
        hosts
    }
}
impl Hosts {
    pub fn get(&self, id: &str) -> Option<&ServiceHost> {
        self.devices.get(id)
    }
    pub fn get_mut(&mut self, id: &str) -> Option<&mut ServiceHost> {
        self.devices.get_mut(id)
    }
    pub fn selections(&mut self) -> impl Iterator<Item = &mut ServiceHost> {
        self.devices.values_mut().filter(|s| s.selection)
    }
    pub fn states(&self) -> Value {
        Value::Object(
            self.devices
                .iter()
                .filter(|(_, s)| s.selection)
                .map(|(id, s)| (id.clone(), s.status["state"].clone()))
                .collect(),
        )
    }
    pub fn resolve(&mut self, id: &str, selection: bool) -> Result<&mut ServiceHost> {
        ensure!(
            selection == crate::distribution::SELECTION_ROLES.contains(&id),
            "unsupported service role"
        );
        let host = self
            .devices
            .entry(id.into())
            .or_insert_with(|| ServiceHost::device(id, selection));
        host.request_id = self.request_id.clone();
        Ok(host)
    }
    fn all(&mut self) -> impl Iterator<Item = &mut ServiceHost> {
        self.devices.values_mut()
    }
    pub fn request_id(&mut self, key: Option<&str>) {
        self.request_id = key.map(str::to_owned);

        if key.is_none() {
            for service in self.devices.values_mut() {
                service.request_id = None;
            }
        }
    }
    pub fn has_job(&self) -> bool {
        self.devices.values().any(|s| s.job.is_some())
    }
    pub fn take_job(&mut self) -> Option<(String, mpsc::Receiver<Result<Value>>)> {
        self.all()
            .find_map(|s| s.job.take().map(|job| (s.id().to_owned(), job)))
    }
    pub fn pump(&mut self) -> bool {
        let mut changed = false;
        for service in self.all() {
            changed |= service.pump();
        }
        changed
    }
    pub fn heartbeat(&mut self, applied: bool) {
        for service in self.all() {
            service.heartbeat(applied);
        }
    }
    pub fn close(&mut self) {
        for service in self.all() {
            service.close();
        }
    }
}
pub(super) fn reconcile(c: &mut Controller) {
    #[cfg(target_os = "macos")]
    if !service_inhibited() {
        providers::discover();
        for (id, hash, selection) in providers::verified_services() {
            // The worker verifies the current signed pair and image again.
            if let Ok(host) = c.services.resolve(&id, selection)
                && host.bind(&hash).is_ok()
            {
                host.manage();
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = c;
}
