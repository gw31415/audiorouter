//! Distribution policy. Reserved names can only increase protection. They
//! never authorize device control or executable code by themselves.
use serde_json::Value;

const FIXED_UID: &str = "Koe_UID";

pub(crate) fn requires_control(uid: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::role(uid).is_some_and(|r| r.control.is_some())
    }
    #[cfg(not(target_os = "macos"))]
    {
        uid == FIXED_UID
    }
}

/// Inventory is built by the host. Include unknown duplex software devices
/// even when no provider has been discovered or its signature check failed.
pub(crate) fn possible_loopback(d: &Value) -> bool {
    let uid = d["uid"].as_str().unwrap_or_default();
    requires_control(uid)
        || crate::devices::mix_namespace(uid)
        || (d["physical"] != true && d["maxInputChannels"].as_u64().unwrap_or(0) > 0)
}

#[cfg(target_os = "macos")]
pub(crate) mod mac {
    pub(crate) const EFFECT_APP: &str = "Koe.app";
    pub(crate) const EFFECT_ID: &str = "dev.amas.koe";
    pub(crate) const EFFECT_DRIVER: &str = "dev.amas.koe.driver";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct Role {
        pub uid: &'static str,
        pub app: &'static str,
        pub bundle: &'static str,
        pub driver: &'static str,
        pub rate: u32,
        pub channels: u32,
        pub control: Option<&'static str>,
        pub legacy: bool,
    }
    // Authorization ceiling. A role still requires signed matching declarations.
    const ROLES: &[Role] = &[
        Role {
            uid: super::FIXED_UID,
            app: EFFECT_APP,
            bundle: EFFECT_ID,
            driver: EFFECT_DRIVER,
            rate: 48000,
            channels: 1,
            control: Some("AC01"),
            legacy: true,
        },
        #[cfg(test)]
        Role {
            uid: "fixture.fx",
            app: "Example.app",
            bundle: "fixture",
            driver: "fixture.driver",
            rate: 44100,
            channels: 2,
            control: None,
            legacy: false,
        },
    ];
    pub(crate) fn role(uid: &str) -> Option<&'static Role> {
        ROLES.iter().find(|r| r.uid == uid)
    }
    pub(crate) fn fixed_effect(uid: &str, driver: &str) -> bool {
        role(uid).is_some_and(|r| r.driver == driver && r.control.is_some())
    }

    pub(crate) fn builtin_mix(uid: &str, driver: &str) -> bool {
        driver == crate::virtual_devices::BUNDLE_ID && crate::devices::mix_token(uid).is_some()
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::mac::*;
    #[test]
    fn unrelated_devices_cannot_claim_official_roles() {
        let uid = "dev.amas.virtualmix.0123456789abcdef0123456789abcdef";
        assert!(fixed_effect("Koe_UID", EFFECT_DRIVER));
        assert!(!fixed_effect("Koe_UID", "org.example.driver"));
        assert!(!fixed_effect("org.example.mic", EFFECT_DRIVER));
        assert!(!builtin_mix(uid, EFFECT_DRIVER));
        assert!(!builtin_mix(
            "dev.amas.virtualmix.tap.1",
            crate::virtual_devices::BUNDLE_ID
        ));
        assert!(!builtin_mix("Koe_UID", crate::virtual_devices::BUNDLE_ID));
        assert!(builtin_mix(uid, crate::virtual_devices::BUNDLE_ID));
        let old = "dev.amas.audiorouter.0123456789abcdef0123456789abcdef";
        assert!(!builtin_mix(old, crate::virtual_devices::BUNDLE_ID));
        assert!(!builtin_mix(old, "dev.amas.audiorouter.driver"));
    }
}

// Reservations only prevent a protected input being treated as a raw
// device before discovery. Positive authority requires the signed pair.
pub(crate) const SELECTION_ID: &str = "dev.amas.appcapture";
pub(crate) const SELECTION_ROLES: &[&str] = &[
    SELECTION_ID,
    #[cfg(test)]
    "example.second",
];
pub(crate) fn selection_owner(uid: &str) -> Option<&'static str> {
    SELECTION_ROLES.iter().copied().find(|id| {
        uid.strip_prefix(id)
            .is_some_and(|tail| tail.starts_with('.'))
    })
}
