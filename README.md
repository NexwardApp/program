# Nexward program

One Anchor program on Solana. It holds the vault, which is the only recipient of the Nexward coin's creator fees, and the
locker. The vault splits every lamport it receives in code: half to the EFF, half to a weekly stream for holders who lock.

## How the fees move

1. A swap of the coin leaves a creator fee on its pump.fun bonding curve, or on its pool once the curve is sold out.
2. The coin's fee sharing config names one shareholder, the vault, with 10,000 basis points, and its admin key is
   revoked. The fee program's open payout instruction moves the fees into the vault.
3. `collect` books what arrived, half for the cause and half for the pot. Solana added with `top_up` goes to the pot whole.
4. `weekly` runs once per week, from Monday 14:00 UTC. It pays the cause, starts a seven day stream in the locker and
   writes a receipt account: week, time, slot, amount paid to the cause, amount streamed.
5. Holders lock the coin and earn the stream second by second, in proportion to their lock. Unlocking takes seven days.

## Instructions

| Instruction | Signer | Refuses |
| :--- | :--- | :--- |
| `initialize` | the program's upgrade authority, once | anyone else |
| `bind` | the launcher, once | a coin without a pump.fun curve, one not paired with Solana, one with cashback or holder rewards, one whose fee sharing pays anyone but the vault or can still be edited |
| `collect`, `top_up` | any wallet | a zero amount |
| `weekly` | any wallet | a second run in the same week, any other cause account |
| `lock`, `request_unlock`, `cancel_unlock`, `withdraw`, `claim`, `close_position` | the position's owner | more than is locked, a withdrawal before seven days, closing a position that holds anything |

There is no admin instruction, no pause and no setter.

## Addresses

| | Address |
| :--- | :--- |
| Program | `DSrnoduZTxSLaDPeTpFSPeGZqu4YvSZ4W8mpta5C8HEW` |
| Vault, seeds `["vault"]` | `WbLyHDSDkNR29kRKPCk6KsWPXytj52B6bApWFCcwjCp` |
| Cause, the EFF's published Solana address, a constant in the code | `7q6i7ohv1hkXTMk4maUSFkyBFTNivyQtvBxCEQnPR821` |

The program runs on Solana's development network, where the vault has named the coin
`HxVmnqTYccHUuSTSvmwvHm89WyvkQmhv5tSiug38xKxf`. The program and vault addresses are the same on every cluster.

## Build and test

```
anchor build
cargo test -p nexward-tests
python3 scripts/mutate.py
```

Anchor 1.2.2, platform tools v1.57, SBPF v3. The tests run the built program in LiteSVM: 11 on the vault, 12 on the locker,
and 4 random runs of 1,500 steps that check after every step that the vault covers both halves, the locker covers every
reward it owes, and the coin account holds exactly what is locked and unlocking. `mutate.py` breaks the program in 55
ways, one line at a time, and the tests catch each of them.
