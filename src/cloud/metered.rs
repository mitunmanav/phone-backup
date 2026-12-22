//! Whether this computer is online through a connection the user pays for by the amount sent,
//! such as a phone's hotspot, so a send can ask first.

/// True when Windows says the connection costs by the amount sent, is roaming, or is near or
/// over its data limit, or when NetworkManager on Linux says or guesses the connection is
/// metered. False when it is not, or when the system cannot tell.
pub fn metered() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::NetworkManagement::IpHelper::GetNetworkConnectivityHint;
        use windows_sys::Win32::Networking::WinSock::{
            NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityCostHintFixed,
            NetworkConnectivityCostHintVariable,
        };
        // SAFETY: a struct of plain numbers and flags, for which all zeros is a valid value.
        let mut hint: NL_NETWORK_CONNECTIVITY_HINT = unsafe { std::mem::zeroed() };
        // SAFETY: `hint` is a plain struct the call fills in; nothing else is passed.
        if unsafe { GetNetworkConnectivityHint(&mut hint) } != 0 {
            return false;
        }
        costs(
            hint.ConnectivityCost == NetworkConnectivityCostHintFixed
                || hint.ConnectivityCost == NetworkConnectivityCostHintVariable,
            hint.Roaming,
            hint.ApproachingDataLimit || hint.OverDataLimit,
        )
    }
    #[cfg(all(target_os = "linux", feature = "gui"))]
    {
        network_manager().is_some_and(nm_metered)
    }
    #[cfg(not(any(windows, all(target_os = "linux", feature = "gui"))))]
    false
}

/// What NetworkManager says of the connection in use (its `Metered` property), over the system's
/// D-Bus. None without NetworkManager, as on a computer that sets up its network another way.
/// Asked as a send starts, on the window's thread, so it waits a second at most.
#[cfg(all(target_os = "linux", feature = "gui"))]
fn network_manager() -> Option<u32> {
    use futures_executor::block_on;
    use zbus::zvariant::OwnedValue;
    let builder = zbus::connection::Builder::system().ok()?;
    let bus = block_on(
        builder
            .method_timeout(std::time::Duration::from_secs(1))
            .build(),
    )
    .ok()?;
    let reply = block_on(bus.call_method(
        Some("org.freedesktop.NetworkManager"),
        "/org/freedesktop/NetworkManager",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &("org.freedesktop.NetworkManager", "Metered"),
    ))
    .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    u32::try_from(value).ok()
}

/// NetworkManager's `Metered` number: 1 is yes and 3 is a guess of yes (a phone's hotspot, say);
/// 0 unknown, 2 no and 4 a guess of no.
#[cfg_attr(not(all(target_os = "linux", feature = "gui")), allow(dead_code))]
fn nm_metered(value: u32) -> bool {
    matches!(value, 1 | 3)
}

/// The rule [`metered`] applies to what Windows says.
#[cfg_attr(not(windows), allow(dead_code))]
fn costs(by_amount: bool, roaming: bool, near_limit: bool) -> bool {
    by_amount || roaming || near_limit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_that_costs_by_the_amount_sent_is_metered() {
        assert!(costs(true, false, false));
        assert!(costs(false, true, false));
        assert!(costs(false, false, true));
        assert!(!costs(false, false, false));
    }

    #[test]
    fn network_manager_says_metered_when_it_knows_or_guesses() {
        assert!(nm_metered(1));
        assert!(nm_metered(3));
        assert!(!nm_metered(0));
        assert!(!nm_metered(2));
        assert!(!nm_metered(4));
    }

    #[test]
    fn asking_the_system_never_fails() {
        let _ = metered();
    }
}
