//! The parts of a pump.fun launch that `bind` checks, read from the raw accounts.
//!
//! Layouts follow the public IDLs of the pump and pump_fees programs. Both programs only ever append fields, so the
//! offsets below stay valid when an account grows.
use anchor_lang::prelude::*;

pub const PUMP: Pubkey = pubkey!("6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P");
pub const PUMP_FEES: Pubkey = pubkey!("pfeeUxB6jkeY1Hxd7CsFCAjcbHA9rWtchMGdZ6VojVZ");

const BONDING_CURVE: [u8; 8] = [23, 183, 248, 55, 96, 216, 172, 96];
const SHARING_CONFIG: [u8; 8] = [216, 74, 9, 0, 56, 140, 93, 75];
const ACTIVE: u8 = 1;
const ALL_BPS: u16 = 10_000;

fn key_at(data: &[u8], at: usize) -> Option<Pubkey> {
    Some(Pubkey::new_from_array(data.get(at..at + 32)?.try_into().ok()?))
}

/// The fields of a bonding curve that decide where its creator fees go.
pub struct Curve {
    pub creator: Pubkey,
    pub cashback: bool,
    /// The default key when the coin is paired with Solana.
    pub quote_mint: Pubkey,
    pub holder_reward: bool,
}

impl Curve {
    pub fn read(data: &[u8]) -> Option<Self> {
        if data.get(..8)? != BONDING_CURVE {
            return None;
        }
        // 8 discriminator, five u64, complete: the creator starts at 49.
        Some(Self {
            creator: key_at(data, 49)?,
            cashback: *data.get(82)? != 0,
            quote_mint: key_at(data, 83)?,
            holder_reward: *data.get(124)? != 0,
        })
    }
}

/// True when the sharing config of `mint` pays everything to `recipient` and its admin can no longer change that.
pub fn pays_only(data: &[u8], mint: &Pubkey, recipient: &Pubkey) -> bool {
    let read = || -> Option<bool> {
        // 8 discriminator, bump, version, status (10), mint (11), admin (43), admin_revoked (75), vec length (76).
        let head = data.get(..8)? == SHARING_CONFIG && *data.get(10)? == ACTIVE && key_at(data, 11)? == *mint;
        let locked = *data.get(75)? == 1;
        let one = u32::from_le_bytes(data.get(76..80)?.try_into().ok()?) == 1;
        let whole = u16::from_le_bytes(data.get(112..114)?.try_into().ok()?) == ALL_BPS;
        Some(head && locked && one && whole && key_at(data, 80)? == *recipient)
    };
    read().unwrap_or(false)
}
