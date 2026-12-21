//! Whether this computer is online through a connection the user pays for by the amount sent,
//! such as a phone's hotspot, so a send can ask first.

/// True when Windows says the connection costs by the amount sent, is roaming, or is near or
/// over its data limit. False when it is not, or when Windows cannot tell.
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
    #[cfg(not(windows))]
    false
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
    fn asking_windows_never_fails() {
        let _ = metered();
    }
}
