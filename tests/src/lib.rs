//! A chain in memory with the compiled program, a coin, and the two pump.fun accounts `bind` reads.
use anchor_lang::{prelude::Pubkey, AccountDeserialize, InstructionData, ToAccountMetas};
use litesvm::LiteSVM;
use solana_account::Account;
use solana_clock::Clock;
use solana_instruction::Instruction;
pub use solana_keypair::Keypair;
use solana_message::Message;
pub use solana_signer::Signer;
use solana_transaction::Transaction;

pub use nexward::{Locker, Position, Receipt, Vault, CAUSE, MONDAY_1400, SCALE, WEEK};

pub const SOL: u64 = 1_000_000_000;
pub const COIN: u64 = 1_000_000;
pub const PUMP: Pubkey = anchor_lang::pubkey!("6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P");
pub const PUMP_FEES: Pubkey = anchor_lang::pubkey!("pfeeUxB6jkeY1Hxd7CsFCAjcbHA9rWtchMGdZ6VojVZ");
pub const TOKEN_2022: Pubkey = anchor_lang::pubkey!("TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb");
pub const LOADER: Pubkey = anchor_lang::pubkey!("BPFLoaderUpgradeab1e11111111111111111111111");
/// A Wednesday; the week of the start time began on the Monday before it.
pub const T0: i64 = MONDAY_1400 + 2_900 * WEEK + 2 * 86_400;

pub fn pda(seeds: &[&[u8]], program: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(seeds, program).0
}
pub fn vault() -> Pubkey {
    pda(&[b"vault"], &nexward::ID)
}
pub fn locker() -> Pubkey {
    pda(&[b"locker"], &nexward::ID)
}
pub fn coins() -> Pubkey {
    pda(&[b"coins"], &nexward::ID)
}
pub fn position(owner: &Pubkey) -> Pubkey {
    pda(&[b"position", owner.as_ref()], &nexward::ID)
}
pub fn receipt(i: u64) -> Pubkey {
    pda(&[b"receipt", &i.to_le_bytes()], &nexward::ID)
}

/// What the stand-in pump.fun accounts say; the defaults are a coin whose fees are locked to the vault.
#[derive(Clone)]
pub struct Launch {
    pub creator: Option<Pubkey>,
    pub quote_mint: Pubkey,
    pub cashback: bool,
    pub holder_reward: bool,
    pub status: u8,
    pub revoked: bool,
    pub shareholders: Vec<(Pubkey, u16)>,
    pub config_mint: Option<Pubkey>,
    pub curve_owner: Pubkey,
    pub config_owner: Pubkey,
}

impl Default for Launch {
    fn default() -> Self {
        Self {
            creator: None,
            quote_mint: Pubkey::default(),
            cashback: false,
            holder_reward: false,
            status: 1,
            revoked: true,
            shareholders: vec![(vault(), 10_000)],
            config_mint: None,
            curve_owner: PUMP,
            config_owner: PUMP_FEES,
        }
    }
}

pub struct World {
    pub svm: LiteSVM,
    pub deployer: Keypair,
    pub launcher: Keypair,
    pub mint: Pubkey,
}

pub fn token_account(owner: &Pubkey) -> Pubkey {
    pda(&[b"wallet", owner.as_ref()], &TOKEN_2022)
}

impl World {
    /// The program deployed, nothing opened yet.
    pub fn deployed() -> Self {
        let mut svm = LiteSVM::new();
        let built = concat!(env!("CARGO_MANIFEST_DIR"), "/../target/deploy/nexward.so");
        let so = std::env::var("NEXWARD_SO").unwrap_or_else(|_| built.into());
        let code = std::fs::read(so).expect("run anchor build first");
        let (deployer, launcher) = (Keypair::new(), Keypair::new());
        let data_key = pda(&[nexward::ID.as_ref()], &LOADER);
        svm.add_program(nexward::ID, &code).unwrap();
        // The loader's own header: state 3, slot, the upgrade authority.
        let mut data = vec![3u8, 0, 0, 0];
        data.extend(0u64.to_le_bytes());
        data.push(1);
        data.extend(deployer.pubkey().to_bytes());
        data.extend(&code);
        put(&mut svm, data_key, LOADER, data);
        let mut w = Self { svm, deployer, launcher, mint: Pubkey::new_unique() };
        for k in [w.deployer.pubkey(), w.launcher.pubkey(), CAUSE] {
            w.svm.airdrop(&k, 10 * SOL).unwrap();
        }
        w.set_time(T0);
        let mut mint = vec![0u8; 82];
        mint[36..44].copy_from_slice(&(1_000_000_000 * COIN).to_le_bytes());
        mint[44] = 6;
        mint[45] = 1;
        put(&mut w.svm, w.mint, TOKEN_2022, mint);
        w
    }

    pub fn open() -> Self {
        let mut w = Self::deployed();
        w.initialize().unwrap();
        w
    }

    pub fn bound() -> Self {
        let mut w = Self::open();
        w.launch(&Launch::default());
        w.bind().unwrap();
        w
    }

    pub fn initialize(&mut self) -> Result<(), String> {
        let d = self.deployer.insecure_clone();
        self.initialize_as(&d)
    }
    pub fn initialize_as(&mut self, who: &Keypair) -> Result<(), String> {
        self.initialize_with(who, pda(&[nexward::ID.as_ref()], &LOADER))
    }
    /// The loader's record of some other program, whose upgrade authority is `who`.
    pub fn foreign_program_data(&mut self, who: &Keypair) -> Pubkey {
        let mut data = vec![3u8, 0, 0, 0];
        data.extend(0u64.to_le_bytes());
        data.push(1);
        data.extend(who.pubkey().to_bytes());
        let key = Pubkey::new_unique();
        put(&mut self.svm, key, LOADER, data);
        key
    }
    pub fn initialize_with(&mut self, who: &Keypair, program_data: Pubkey) -> Result<(), String> {
        let accounts = nexward::accounts::Initialize {
            authority: who.pubkey(),
            vault: vault(),
            program: nexward::ID,
            program_data,
            system_program: Pubkey::default(),
        };
        let launcher = self.launcher.pubkey();
        self.send(who, accounts, nexward::instruction::Initialize { launcher })
    }

    pub fn curve(&self) -> Pubkey {
        pda(&[b"bonding-curve", self.mint.as_ref()], &PUMP)
    }
    pub fn config(&self) -> Pubkey {
        pda(&[b"sharing-config", self.mint.as_ref()], &PUMP_FEES)
    }

    pub fn launch(&mut self, l: &Launch) {
        let mut c = vec![23u8, 183, 248, 55, 96, 216, 172, 96];
        c.extend([0u8; 41]);
        c.extend(l.creator.unwrap_or(self.config()).to_bytes());
        c.extend([0, l.cashback as u8]);
        c.extend(l.quote_mint.to_bytes());
        c.extend([0u8; 9]);
        c.push(l.holder_reward as u8);
        c.resize(206, 0);
        let mut s = vec![216u8, 74, 9, 0, 56, 140, 93, 75, 255, 2, l.status];
        s.extend(l.config_mint.unwrap_or(self.mint).to_bytes());
        s.extend([7u8; 32]);
        s.push(l.revoked as u8);
        s.extend((l.shareholders.len() as u32).to_le_bytes());
        for (k, bps) in &l.shareholders {
            s.extend(k.to_bytes());
            s.extend(bps.to_le_bytes());
        }
        s.resize(1024, 0);
        let (curve, config) = (self.curve(), self.config());
        put(&mut self.svm, curve, l.curve_owner, c);
        put(&mut self.svm, config, l.config_owner, s);
    }

    pub fn bind(&mut self) -> Result<(), String> {
        let l = self.launcher.insecure_clone();
        self.bind_as(&l)
    }
    pub fn bind_as(&mut self, who: &Keypair) -> Result<(), String> {
        let accounts = nexward::accounts::Bind {
            launcher: who.pubkey(),
            vault: vault(),
            mint: self.mint,
            bonding_curve: self.curve(),
            sharing_config: self.config(),
            locker: locker(),
            coins: coins(),
            token_program: TOKEN_2022,
            system_program: Pubkey::default(),
        };
        self.send(who, accounts, nexward::instruction::Bind {})
    }

    /// A wallet with Solana and coins.
    pub fn holder(&mut self, amount: u64) -> Keypair {
        let k = Keypair::new();
        self.svm.airdrop(&k.pubkey(), 100 * SOL).unwrap();
        let mut a = vec![0u8; 165];
        a[..32].copy_from_slice(&self.mint.to_bytes());
        a[32..64].copy_from_slice(&k.pubkey().to_bytes());
        a[64..72].copy_from_slice(&amount.to_le_bytes());
        a[108] = 1;
        put(&mut self.svm, token_account(&k.pubkey()), TOKEN_2022, a);
        k
    }

    /// The network changing its rent, in lamports per byte.
    pub fn set_rent(&mut self, per_byte: u64) {
        #[allow(deprecated)]
        let rent = solana_rent::Rent { lamports_per_byte: per_byte, ..Default::default() };
        self.svm.set_sysvar(&rent);
    }

    /// Creator fees reaching the vault, as a plain credit of its account.
    pub fn fees(&mut self, lamports: u64) {
        let mut a = self.svm.get_account(&vault()).unwrap();
        a.lamports += lamports;
        self.svm.set_account(vault(), a).unwrap();
    }

    pub fn collect(&mut self, who: &Keypair) -> Result<(), String> {
        self.send(who, nexward::accounts::Collect { vault: vault() }, nexward::instruction::Collect {})
    }
    pub fn top_up(&mut self, who: &Keypair, amount: u64) -> Result<(), String> {
        let a = nexward::accounts::TopUp { payer: who.pubkey(), vault: vault(), system_program: Pubkey::default() };
        self.send(who, a, nexward::instruction::TopUp { amount })
    }
    pub fn weekly(&mut self, who: &Keypair) -> Result<(), String> {
        self.weekly_to(who, CAUSE)
    }
    pub fn weekly_to(&mut self, who: &Keypair, cause: Pubkey) -> Result<(), String> {
        let a = nexward::accounts::Weekly {
            payer: who.pubkey(),
            vault: vault(),
            locker: locker(),
            cause,
            receipt: receipt(self.vault().receipt_count),
            system_program: Pubkey::default(),
        };
        self.send(who, a, nexward::instruction::Weekly {})
    }
    pub fn lock(&mut self, who: &Keypair, amount: u64) -> Result<(), String> {
        let a = nexward::accounts::Lock {
            owner: who.pubkey(),
            vault: vault(),
            mint: self.mint,
            locker: locker(),
            coins: coins(),
            position: position(&who.pubkey()),
            owner_coins: token_account(&who.pubkey()),
            token_program: TOKEN_2022,
            system_program: Pubkey::default(),
        };
        self.send(who, a, nexward::instruction::Lock { amount })
    }
    fn move_coins(&self, who: &Keypair, of: &Pubkey) -> nexward::accounts::MoveCoins {
        nexward::accounts::MoveCoins {
            owner: who.pubkey(),
            vault: vault(),
            mint: self.mint,
            locker: locker(),
            coins: coins(),
            position: position(of),
            owner_coins: token_account(&who.pubkey()),
            token_program: TOKEN_2022,
        }
    }
    pub fn request_unlock(&mut self, who: &Keypair, amount: u64) -> Result<(), String> {
        let a = self.move_coins(who, &who.pubkey());
        self.send(who, a, nexward::instruction::RequestUnlock { amount })
    }
    pub fn withdraw(&mut self, who: &Keypair) -> Result<(), String> {
        self.withdraw_of(who, &who.pubkey())
    }
    /// A withdrawal of the signer's own position into the coin account of someone else.
    pub fn withdraw_into(&mut self, who: &Keypair, to: &Pubkey) -> Result<(), String> {
        let mut a = self.move_coins(who, &who.pubkey());
        a.owner_coins = token_account(to);
        self.send(who, a, nexward::instruction::Withdraw {})
    }
    pub fn withdraw_of(&mut self, who: &Keypair, of: &Pubkey) -> Result<(), String> {
        let a = self.move_coins(who, of);
        self.send(who, a, nexward::instruction::Withdraw {})
    }
    pub fn cancel_unlock(&mut self, who: &Keypair) -> Result<(), String> {
        let k = who.pubkey();
        let a = nexward::accounts::ChangePosition { owner: k, locker: locker(), position: position(&k) };
        self.send(who, a, nexward::instruction::CancelUnlock {})
    }
    pub fn claim(&mut self, who: &Keypair) -> Result<(), String> {
        self.claim_of(who, &who.pubkey())
    }
    pub fn claim_of(&mut self, who: &Keypair, of: &Pubkey) -> Result<(), String> {
        let a = nexward::accounts::ChangePosition { owner: who.pubkey(), locker: locker(), position: position(of) };
        self.send(who, a, nexward::instruction::Claim {})
    }
    pub fn close(&mut self, who: &Keypair) -> Result<(), String> {
        let a = nexward::accounts::ClosePosition { owner: who.pubkey(), position: position(&who.pubkey()) };
        self.send(who, a, nexward::instruction::ClosePosition {})
    }

    /// Sends one instruction; a program error comes back as its name.
    fn send(&mut self, who: &Keypair, a: impl ToAccountMetas, d: impl InstructionData) -> Result<(), String> {
        let ix = Instruction { program_id: nexward::ID, accounts: a.to_account_metas(None), data: d.data() };
        self.svm.expire_blockhash();
        let tx = Transaction::new(&[who], Message::new(&[ix], Some(&who.pubkey())), self.svm.latest_blockhash());
        match self.svm.send_transaction(tx) {
            Ok(_) => Ok(()),
            Err(e) => {
                let logs = e.meta.logs.join("\n");
                let name = logs.split("Error Code: ").nth(1).and_then(|s| s.split('.').next());
                Err(name.map(str::to_string).unwrap_or(format!("{:?}\n{logs}", e.err)))
            }
        }
    }

    pub fn now(&self) -> i64 {
        self.svm.get_sysvar::<Clock>().unix_timestamp
    }
    pub fn set_time(&mut self, t: i64) {
        let mut c = self.svm.get_sysvar::<Clock>();
        c.unix_timestamp = t;
        c.slot += 1;
        self.svm.set_sysvar(&c);
    }
    pub fn pass(&mut self, seconds: i64) {
        self.set_time(self.now() + seconds);
    }
    /// The next Monday 14:00 UTC.
    pub fn next_monday(&mut self) {
        let since = (self.now() - MONDAY_1400).rem_euclid(WEEK);
        self.pass(WEEK - since);
    }

    pub fn lamports(&self, k: &Pubkey) -> u64 {
        self.svm.get_account(k).map_or(0, |a| a.lamports)
    }
    /// Lamports above the account's rent.
    pub fn free(&self, k: &Pubkey) -> u64 {
        let a = self.svm.get_account(k).unwrap();
        a.lamports - self.svm.minimum_balance_for_rent_exemption(a.data.len())
    }
    pub fn balance(&self, k: &Pubkey) -> u64 {
        u64::from_le_bytes(self.svm.get_account(k).unwrap().data[64..72].try_into().unwrap())
    }
    fn read<T: AccountDeserialize>(&self, k: Pubkey) -> T {
        T::try_deserialize(&mut &self.svm.get_account(&k).unwrap().data[..]).unwrap()
    }
    pub fn vault(&self) -> Vault {
        self.read(vault())
    }
    pub fn locker(&self) -> Locker {
        self.read(locker())
    }
    pub fn receipt(&self, i: u64) -> Receipt {
        self.read(receipt(i))
    }
    pub fn has_position(&self, k: &Pubkey) -> bool {
        self.svm.get_account(&position(k)).is_some_and(|a| !a.data.is_empty())
    }
    pub fn position(&self, k: &Pubkey) -> Position {
        self.read(position(k))
    }

    /// What `claim` would pay `k` now, computed apart from the program.
    pub fn earned(&self, k: &Pubkey) -> u64 {
        if !self.has_position(k) {
            return 0;
        }
        let (l, p) = (self.locker(), self.position(k));
        let to = self.now().min(l.period_finish);
        let mut per = l.reward_per_token;
        if to > l.last_update && l.total_locked > 0 {
            per += l.rate_scaled * (to - l.last_update) as u128 / l.total_locked as u128;
        }
        p.rewards + (p.locked as u128 * (per - p.reward_per_token_paid) / SCALE) as u64
    }
}

fn put(svm: &mut LiteSVM, k: Pubkey, owner: Pubkey, data: Vec<u8>) {
    let lamports = svm.minimum_balance_for_rent_exemption(data.len());
    svm.set_account(k, Account { lamports, data, owner, executable: false, rent_epoch: u64::MAX }).unwrap();
}
