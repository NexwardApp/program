//! Nexward: the fee vault and the locker of one coin.
//!
//! The coin is launched on pump.fun and its creator fee sharing is set, once and for good, to pay everything to the
//! vault account of this program. All Solana that arrives in the vault is split in half: one half for the cause, one
//! half for the weekly pot. Once a week anyone can call `weekly`, which pays the cause and starts a seven-day stream
//! to the holders who lock the coin.
//!
//! The only privileged act is `bind`, once, by the launcher: it names the coin and opens its locker, and it goes
//! through only while the coin's creator fees are locked to the vault. No instruction moves funds anywhere but to the
//! cause, to lockers in proportion to their lock, and back to the owner of a lock.
use anchor_lang::prelude::*;
use anchor_lang::system_program;
use anchor_spl::token_interface::{self, Mint, TokenAccount, TokenInterface, TransferChecked};

mod pump;

declare_id!("DSrnoduZTxSLaDPeTpFSPeGZqu4YvSZ4W8mpta5C8HEW");

/// The Solana address the Electronic Frontier Foundation publishes on eff.org/pages/cryptocurrency-donations.
pub const CAUSE: Pubkey = pubkey!("7q6i7ohv1hkXTMk4maUSFkyBFTNivyQtvBxCEQnPR821");

pub const WEEK: i64 = 7 * 24 * 3600;
/// Monday 1970-01-05 14:00 UTC; week boundaries fall on Mondays at 14:00 UTC.
pub const MONDAY_1400: i64 = 396_000;
pub const DURATION: i64 = WEEK;
pub const UNLOCK_DELAY: i64 = WEEK;
/// Reward figures carry 18 extra decimals. With the coin's supply of 10^15 base units an update rounds away less than
/// one lamport, and the whole supply of Solana streamed many times over still fits in 128 bits.
pub const SCALE: u128 = 1_000_000_000_000_000_000;

#[program]
pub mod nexward {
    use super::*;

    /// Opens the vault. Only the program's upgrade authority can do it, so nobody can take the vault's place between
    /// the deployment and this call.
    pub fn initialize(ctx: Context<Initialize>, launcher: Pubkey) -> Result<()> {
        require_keys_neq!(launcher, Pubkey::default(), Fault::ZeroAddress);
        let now = Clock::get()?.unix_timestamp;
        let vault = &mut ctx.accounts.vault;
        vault.launcher = launcher;
        vault.epoch0 = now - (now - MONDAY_1400).rem_euclid(WEEK);
        vault.bump = ctx.bumps.vault;
        Ok(())
    }

    /// Names the coin and opens its locker. Once, by the launcher, and only for a coin launched on pump.fun against
    /// Solana whose creator fees are all paid to the vault under a sharing config that can no longer be edited.
    pub fn bind(ctx: Context<Bind>) -> Result<()> {
        let mint = ctx.accounts.mint.key();
        let vault_key = ctx.accounts.vault.key();
        require_keys_eq!(ctx.accounts.vault.mint, Pubkey::default(), Fault::AlreadyBound);

        let curve = pump::Curve::read(&ctx.accounts.bonding_curve.try_borrow_data()?).ok_or(Fault::NotAPumpCoin)?;
        require_keys_eq!(curve.quote_mint, Pubkey::default(), Fault::NotPairedWithSolana);
        require!(!curve.cashback && !curve.holder_reward, Fault::FeesGoElsewhere);
        require_keys_eq!(curve.creator, ctx.accounts.sharing_config.key(), Fault::FeesGoElsewhere);
        require!(
            pump::pays_only(&ctx.accounts.sharing_config.try_borrow_data()?, &mint, &vault_key),
            Fault::FeesGoElsewhere
        );

        ctx.accounts.vault.mint = mint;
        ctx.accounts.vault.bound_slot = Clock::get()?.slot;
        ctx.accounts.locker.bump = ctx.bumps.locker;
        ctx.accounts.locker.coins_bump = ctx.bumps.coins;
        emit!(Bound { mint });
        Ok(())
    }

    /// Anyone: splits the Solana that has arrived in the vault, half to the cause and half to the pot.
    pub fn collect(ctx: Context<Collect>) -> Result<()> {
        let lamports = ctx.accounts.vault.to_account_info().lamports();
        ctx.accounts.vault.split(lamports)
    }

    /// Anyone: adds Solana to the next weekly stream of the pot.
    pub fn top_up(ctx: Context<TopUp>, amount: u64) -> Result<()> {
        require!(amount > 0, Fault::ZeroAmount);
        let to = system_program::Transfer {
            from: ctx.accounts.payer.to_account_info(),
            to: ctx.accounts.vault.to_account_info(),
        };
        system_program::transfer(CpiContext::new(system_program::ID, to), amount)?;
        let vault = &mut ctx.accounts.vault;
        vault.pot_accrued = add(vault.pot_accrued, amount)?;
        vault.top_up_total = add(vault.top_up_total, amount)?;
        emit!(ToppedUp { from: ctx.accounts.payer.key(), amount });
        Ok(())
    }

    /// Anyone, once per week from Monday 14:00 UTC: split, pay the cause, start the pot's next stream, and leave a
    /// receipt account behind.
    pub fn weekly(ctx: Context<Weekly>) -> Result<()> {
        let clock = Clock::get()?;
        let now = clock.unix_timestamp;
        let vault_info = ctx.accounts.vault.to_account_info();
        let vault = &mut ctx.accounts.vault;
        require_keys_neq!(vault.mint, Pubkey::default(), Fault::NotBound);

        let week = u64::try_from((now - vault.epoch0).div_euclid(WEEK)).map_err(|_| Fault::TooEarly)?;
        require!(week >= vault.next_week, Fault::TooEarly);
        vault.next_week = week + 1;
        vault.split(vault_info.lamports())?;

        // An account cannot be left with less than its rent. After a rise in the rent the run pays what the vault can
        // spare, and a payment too small for the cause's account to exist waits as well.
        let spare = above_rent(&vault_info)?;
        let cause = ctx.accounts.cause.to_account_info();
        let floor = Rent::get()?.minimum_balance(cause.data_len());
        let mut paid = vault.cause_accrued.min(spare);
        if cause.lamports().saturating_add(paid) < floor {
            paid = 0;
        }
        vault.cause_accrued -= paid;
        vault.cause_paid_total = add(vault.cause_paid_total, paid)?;

        // With an empty pot the stream still restarts when reward is waiting from a time nobody was locked.
        let locker = &mut ctx.accounts.locker;
        locker.update(now)?;
        let pot = vault.pot_accrued.min(spare - paid);
        vault.pot_accrued -= pot;
        if pot != 0 || locker.unassigned != 0 {
            vault.pot_funded_total = add(vault.pot_funded_total, pot)?;
            locker.fund(pot, now)?;
        }

        let receipt = &mut ctx.accounts.receipt;
        receipt.index = vault.receipt_count;
        receipt.week = week;
        receipt.timestamp = now;
        receipt.slot = clock.slot;
        receipt.cause_paid = paid;
        receipt.pot_funded = pot;
        vault.receipt_count = add(vault.receipt_count, 1)?;
        emit!(WeeklyRun { week, cause_paid: paid, pot_funded: pot });

        let locker_info = ctx.accounts.locker.to_account_info();
        vault_info.sub_lamports(add(paid, pot)?)?;
        cause.add_lamports(paid)?;
        locker_info.add_lamports(pot)?;
        Ok(())
    }

    /// Locks coins of the signer. The position is credited with what the locker's account actually received.
    pub fn lock(ctx: Context<Lock>, amount: u64) -> Result<()> {
        require!(amount > 0, Fault::ZeroAmount);
        let before = ctx.accounts.coins.amount;
        let accounts = TransferChecked {
            from: ctx.accounts.owner_coins.to_account_info(),
            mint: ctx.accounts.mint.to_account_info(),
            to: ctx.accounts.coins.to_account_info(),
            authority: ctx.accounts.owner.to_account_info(),
        };
        token_interface::transfer_checked(
            CpiContext::new(ctx.accounts.token_program.key(), accounts),
            amount,
            ctx.accounts.mint.decimals,
        )?;
        ctx.accounts.coins.reload()?;
        let received = ctx.accounts.coins.amount.checked_sub(before).ok_or(Fault::Overflow)?;

        let (locker, position) = (&mut ctx.accounts.locker, &mut ctx.accounts.position);
        if position.owner == Pubkey::default() {
            position.owner = ctx.accounts.owner.key();
            position.bump = ctx.bumps.position;
        }
        locker.settle(position)?;
        position.locked = add(position.locked, received)?;
        locker.total_locked = add(locker.total_locked, received)?;
        emit!(Locked { owner: position.owner, amount: received });
        Ok(())
    }

    /// Moves `amount` from locked to unlocking. Coins whose seven days are already over go to the owner first;
    /// everything still unlocking, with the new amount, becomes free seven days from now.
    pub fn request_unlock(ctx: Context<MoveCoins>, amount: u64) -> Result<()> {
        require!(amount > 0, Fault::ZeroAmount);
        let now = Clock::get()?.unix_timestamp;
        ctx.accounts.locker.settle(&mut ctx.accounts.position)?;
        require!(amount <= ctx.accounts.position.locked, Fault::TooMuch);

        let ready = ctx.accounts.position.unlocking;
        if ready != 0 && now >= ctx.accounts.position.unlock_at {
            ctx.accounts.position.unlocking = 0;
            ctx.accounts.send_coins(ready)?;
        }
        let (locker, position) = (&mut ctx.accounts.locker, &mut ctx.accounts.position);
        position.locked -= amount;
        locker.total_locked = locker.total_locked.checked_sub(amount).ok_or(Fault::Overflow)?;
        position.unlocking = add(position.unlocking, amount)?;
        position.unlock_at = now + UNLOCK_DELAY;
        emit!(UnlockRequested { owner: position.owner, amount, unlock_at: position.unlock_at });
        Ok(())
    }

    /// Puts the whole unlocking amount back to locked.
    pub fn cancel_unlock(ctx: Context<ChangePosition>) -> Result<()> {
        let (locker, position) = (&mut ctx.accounts.locker, &mut ctx.accounts.position);
        require!(position.unlocking > 0, Fault::NothingUnlocking);
        locker.settle(position)?;
        let amount = std::mem::take(&mut position.unlocking);
        position.unlock_at = 0;
        position.locked = add(position.locked, amount)?;
        locker.total_locked = add(locker.total_locked, amount)?;
        emit!(UnlockCancelled { owner: position.owner, amount });
        Ok(())
    }

    /// Returns the coins whose seven days are over.
    pub fn withdraw(ctx: Context<MoveCoins>) -> Result<()> {
        let position = &mut ctx.accounts.position;
        require!(position.unlocking > 0, Fault::NothingUnlocking);
        require!(Clock::get()?.unix_timestamp >= position.unlock_at, Fault::StillLocked);
        let amount = std::mem::take(&mut position.unlocking);
        position.unlock_at = 0;
        ctx.accounts.send_coins(amount)
    }

    /// Pays the signer everything their lock has earned. After a rise in the rent the locker pays what it can spare and
    /// keeps the rest owed.
    pub fn claim(ctx: Context<ChangePosition>) -> Result<()> {
        let spare = above_rent(&ctx.accounts.locker.to_account_info())?;
        let (locker, position) = (&mut ctx.accounts.locker, &mut ctx.accounts.position);
        locker.settle(position)?;
        let paid = position.rewards.min(spare);
        position.rewards -= paid;
        if paid == 0 {
            return Ok(());
        }
        locker.rewards_paid = add(locker.rewards_paid, paid)?;
        emit!(RewardPaid { owner: position.owner, amount: paid });
        ctx.accounts.locker.to_account_info().sub_lamports(paid)?;
        ctx.accounts.owner.to_account_info().add_lamports(paid)?;
        Ok(())
    }

    /// Closes an empty position and returns its rent to the owner.
    pub fn close_position(ctx: Context<ClosePosition>) -> Result<()> {
        let p = &ctx.accounts.position;
        require!(p.locked == 0 && p.unlocking == 0 && p.rewards == 0, Fault::PositionNotEmpty);
        Ok(())
    }
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b).ok_or_else(|| Fault::Overflow.into())
}

fn above_rent(account: &AccountInfo) -> Result<u64> {
    Ok(account.lamports().saturating_sub(Rent::get()?.minimum_balance(account.data_len())))
}

// ---------------------------------------------------------------------- state

#[account]
#[derive(InitSpace)]
pub struct Vault {
    pub launcher: Pubkey,
    /// The coin; the default key until `bind`.
    pub mint: Pubkey,
    pub bound_slot: u64,
    pub epoch0: i64,
    pub next_week: u64,
    pub receipt_count: u64,
    pub cause_accrued: u64,
    pub pot_accrued: u64,
    pub cause_paid_total: u64,
    pub pot_funded_total: u64,
    pub top_up_total: u64,
    /// Every lamport that arrived in the vault and was split.
    pub received_total: u64,
    pub bump: u8,
}

impl Vault {
    /// Splits what the account holds above its rent and above what is already spoken for. The network can change the
    /// rent; if it ever rises above what the account holds, there is nothing to split until more arrives.
    fn split(&mut self, lamports: u64) -> Result<()> {
        let rent = Rent::get()?.minimum_balance(8 + Vault::INIT_SPACE);
        let spoken_for = add(add(rent, self.cause_accrued)?, self.pot_accrued)?;
        let fresh = lamports.saturating_sub(spoken_for);
        if fresh == 0 {
            return Ok(());
        }
        let to_pot = fresh / 2;
        let to_cause = fresh - to_pot;
        self.pot_accrued = add(self.pot_accrued, to_pot)?;
        self.cause_accrued = add(self.cause_accrued, to_cause)?;
        self.received_total = add(self.received_total, fresh)?;
        emit!(Split { to_cause, to_pot });
        Ok(())
    }
}

/// The weekly pot. Its own lamports above rent are the reward still owed or still to stream.
#[account]
#[derive(InitSpace)]
pub struct Locker {
    pub total_locked: u64,
    /// Lamports per second, times `SCALE`.
    pub rate_scaled: u128,
    pub period_finish: i64,
    pub last_update: i64,
    /// Lamports per locked base unit since the start, times `SCALE`.
    pub reward_per_token: u128,
    /// Reward that streamed while nothing was locked; added to the next stream.
    pub unassigned: u64,
    pub rewards_funded: u64,
    pub rewards_paid: u64,
    pub bump: u8,
    pub coins_bump: u8,
}

impl Locker {
    /// Brings the reward figures up to `now`. Rounding is always down, so the locker can pay all it owes.
    fn update(&mut self, now: i64) -> Result<()> {
        let to = now.min(self.period_finish);
        if to <= self.last_update {
            return Ok(());
        }
        let streamed = self.rate_scaled.checked_mul((to - self.last_update) as u128).ok_or(Fault::Overflow)?;
        if self.total_locked == 0 {
            self.unassigned = add(self.unassigned, (streamed / SCALE) as u64)?;
        } else {
            let more = streamed / self.total_locked as u128;
            self.reward_per_token = self.reward_per_token.checked_add(more).ok_or(Fault::Overflow)?;
        }
        self.last_update = to;
        Ok(())
    }

    fn settle(&mut self, position: &mut Position) -> Result<()> {
        self.update(Clock::get()?.unix_timestamp)?;
        let since = self.reward_per_token - position.reward_per_token_paid;
        let earned = (position.locked as u128).checked_mul(since).ok_or(Fault::Overflow)? / SCALE;
        position.rewards = add(position.rewards, earned as u64)?;
        position.reward_per_token_paid = self.reward_per_token;
        Ok(())
    }

    /// Starts a new seven-day stream of `amount`, what is left of the current one, and anything unassigned. The
    /// figures are up to date when this runs.
    fn fund(&mut self, amount: u64, now: i64) -> Result<()> {
        let mut scaled = add(amount, std::mem::take(&mut self.unassigned))? as u128 * SCALE;
        if now < self.period_finish {
            let left = self.rate_scaled.checked_mul((self.period_finish - now) as u128).ok_or(Fault::Overflow)?;
            scaled = scaled.checked_add(left).ok_or(Fault::Overflow)?;
        }
        self.rewards_funded = add(self.rewards_funded, amount)?;
        self.rate_scaled = scaled / DURATION as u128;
        self.last_update = now;
        self.period_finish = now + DURATION;
        Ok(())
    }
}

#[account]
#[derive(InitSpace)]
pub struct Position {
    pub owner: Pubkey,
    pub locked: u64,
    pub unlocking: u64,
    pub unlock_at: i64,
    pub rewards: u64,
    pub reward_per_token_paid: u128,
    pub bump: u8,
}

/// One per weekly run, never changed and never closed.
#[account]
#[derive(InitSpace)]
pub struct Receipt {
    pub index: u64,
    pub week: u64,
    pub timestamp: i64,
    pub slot: u64,
    pub cause_paid: u64,
    pub pot_funded: u64,
}

// ---------------------------------------------------------------------- accounts

#[derive(Accounts)]
pub struct Initialize<'info> {
    #[account(mut)]
    pub authority: Signer<'info>,
    #[account(init, payer = authority, space = 8 + Vault::INIT_SPACE, seeds = [b"vault"], bump)]
    pub vault: Account<'info, Vault>,
    #[account(constraint = program.programdata_address()? == Some(program_data.key()) @ Fault::OnlyDeployer)]
    pub program: Program<'info, crate::program::Nexward>,
    #[account(constraint = program_data.upgrade_authority_address == Some(authority.key()) @ Fault::OnlyDeployer)]
    pub program_data: Account<'info, ProgramData>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Bind<'info> {
    #[account(mut)]
    pub launcher: Signer<'info>,
    #[account(mut, seeds = [b"vault"], bump = vault.bump, has_one = launcher @ Fault::OnlyLauncher)]
    pub vault: Box<Account<'info, Vault>>,
    pub mint: Box<InterfaceAccount<'info, Mint>>,
    /// CHECK: the coin's own curve, by address; its fields are read in the handler.
    #[account(
        seeds = [b"bonding-curve", mint.key().as_ref()], bump, seeds::program = pump::PUMP,
        owner = pump::PUMP @ Fault::NotAPumpCoin
    )]
    pub bonding_curve: UncheckedAccount<'info>,
    /// CHECK: the coin's own fee sharing config, by address; its fields are read in the handler.
    #[account(
        seeds = [b"sharing-config", mint.key().as_ref()], bump, seeds::program = pump::PUMP_FEES,
        owner = pump::PUMP_FEES @ Fault::FeesGoElsewhere
    )]
    pub sharing_config: UncheckedAccount<'info>,
    #[account(init, payer = launcher, space = 8 + Locker::INIT_SPACE, seeds = [b"locker"], bump)]
    pub locker: Box<Account<'info, Locker>>,
    #[account(
        init, payer = launcher, seeds = [b"coins"], bump,
        token::mint = mint, token::authority = locker, token::token_program = token_program
    )]
    pub coins: Box<InterfaceAccount<'info, TokenAccount>>,
    pub token_program: Interface<'info, TokenInterface>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Collect<'info> {
    #[account(mut, seeds = [b"vault"], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
}

#[derive(Accounts)]
pub struct TopUp<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(mut, seeds = [b"vault"], bump = vault.bump)]
    pub vault: Account<'info, Vault>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Weekly<'info> {
    #[account(mut)]
    pub payer: Signer<'info>,
    #[account(mut, seeds = [b"vault"], bump = vault.bump)]
    pub vault: Box<Account<'info, Vault>>,
    #[account(mut, seeds = [b"locker"], bump = locker.bump)]
    pub locker: Box<Account<'info, Locker>>,
    /// CHECK: only ever credited, and only at the published address.
    #[account(mut, address = CAUSE)]
    pub cause: UncheckedAccount<'info>,
    #[account(
        init, payer = payer, space = 8 + Receipt::INIT_SPACE,
        seeds = [b"receipt", vault.receipt_count.to_le_bytes().as_ref()], bump
    )]
    pub receipt: Box<Account<'info, Receipt>>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct Lock<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,
    #[account(seeds = [b"vault"], bump = vault.bump, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    pub mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(mut, seeds = [b"locker"], bump = locker.bump)]
    pub locker: Box<Account<'info, Locker>>,
    #[account(mut, seeds = [b"coins"], bump = locker.coins_bump)]
    pub coins: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(
        init_if_needed, payer = owner, space = 8 + Position::INIT_SPACE,
        seeds = [b"position", owner.key().as_ref()], bump
    )]
    pub position: Box<Account<'info, Position>>,
    #[account(mut, token::mint = mint, token::authority = owner, token::token_program = token_program)]
    pub owner_coins: Box<InterfaceAccount<'info, TokenAccount>>,
    pub token_program: Interface<'info, TokenInterface>,
    pub system_program: Program<'info, System>,
}

#[derive(Accounts)]
pub struct MoveCoins<'info> {
    pub owner: Signer<'info>,
    #[account(seeds = [b"vault"], bump = vault.bump, has_one = mint)]
    pub vault: Box<Account<'info, Vault>>,
    pub mint: Box<InterfaceAccount<'info, Mint>>,
    #[account(mut, seeds = [b"locker"], bump = locker.bump)]
    pub locker: Box<Account<'info, Locker>>,
    #[account(mut, seeds = [b"coins"], bump = locker.coins_bump)]
    pub coins: Box<InterfaceAccount<'info, TokenAccount>>,
    #[account(mut, seeds = [b"position", owner.key().as_ref()], bump = position.bump, has_one = owner)]
    pub position: Box<Account<'info, Position>>,
    #[account(mut, token::mint = mint, token::authority = owner, token::token_program = token_program)]
    pub owner_coins: Box<InterfaceAccount<'info, TokenAccount>>,
    pub token_program: Interface<'info, TokenInterface>,
}

impl MoveCoins<'_> {
    fn send_coins(&self, amount: u64) -> Result<()> {
        let accounts = TransferChecked {
            from: self.coins.to_account_info(),
            mint: self.mint.to_account_info(),
            to: self.owner_coins.to_account_info(),
            authority: self.locker.to_account_info(),
        };
        let seeds: &[&[&[u8]]] = &[&[b"locker", &[self.locker.bump]]];
        token_interface::transfer_checked(
            CpiContext::new_with_signer(self.token_program.key(), accounts, seeds),
            amount,
            self.mint.decimals,
        )?;
        emit!(Withdrawn { owner: self.position.owner, amount });
        Ok(())
    }
}

#[derive(Accounts)]
pub struct ChangePosition<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,
    #[account(mut, seeds = [b"locker"], bump = locker.bump)]
    pub locker: Box<Account<'info, Locker>>,
    #[account(mut, seeds = [b"position", owner.key().as_ref()], bump = position.bump, has_one = owner)]
    pub position: Box<Account<'info, Position>>,
}

#[derive(Accounts)]
pub struct ClosePosition<'info> {
    #[account(mut)]
    pub owner: Signer<'info>,
    #[account(mut, close = owner, seeds = [b"position", owner.key().as_ref()], bump = position.bump, has_one = owner)]
    pub position: Box<Account<'info, Position>>,
}

// ---------------------------------------------------------------------- events and errors

#[event]
pub struct Bound {
    pub mint: Pubkey,
}
#[event]
pub struct Split {
    pub to_cause: u64,
    pub to_pot: u64,
}
#[event]
pub struct ToppedUp {
    pub from: Pubkey,
    pub amount: u64,
}
#[event]
pub struct WeeklyRun {
    pub week: u64,
    pub cause_paid: u64,
    pub pot_funded: u64,
}
#[event]
pub struct Locked {
    pub owner: Pubkey,
    pub amount: u64,
}
#[event]
pub struct UnlockRequested {
    pub owner: Pubkey,
    pub amount: u64,
    pub unlock_at: i64,
}
#[event]
pub struct UnlockCancelled {
    pub owner: Pubkey,
    pub amount: u64,
}
#[event]
pub struct Withdrawn {
    pub owner: Pubkey,
    pub amount: u64,
}
#[event]
pub struct RewardPaid {
    pub owner: Pubkey,
    pub amount: u64,
}

#[error_code]
pub enum Fault {
    #[msg("Only the launcher can name the coin")]
    OnlyLauncher,
    #[msg("Only the program's deployer can open the vault")]
    OnlyDeployer,
    #[msg("The vault already has a coin")]
    AlreadyBound,
    #[msg("The vault has no coin yet")]
    NotBound,
    #[msg("Not a coin launched on pump.fun")]
    NotAPumpCoin,
    #[msg("The coin is not paired with Solana")]
    NotPairedWithSolana,
    #[msg("The coin's creator fees are not locked to the vault")]
    FeesGoElsewhere,
    #[msg("This week's run has already been sent")]
    TooEarly,
    #[msg("The amount is zero")]
    ZeroAmount,
    #[msg("The address is empty")]
    ZeroAddress,
    #[msg("More than the position has locked")]
    TooMuch,
    #[msg("The seven days are not over")]
    StillLocked,
    #[msg("Nothing is unlocking")]
    NothingUnlocking,
    #[msg("The position still holds coins or reward")]
    PositionNotEmpty,
    #[msg("Arithmetic overflow")]
    Overflow,
}
