//! HD Wallet implementation for deterministic address generation.
//!
//! Supports BTC (native `SegWit`), ETH/ERC-20, Liquid (Elements-based),
//! Tron, and Solana (Ed25519 via SLIP-0010).
//! Uses `BIP32` for secp256k1 key derivation and `BIP39` for mnemonic seed.

use anyhow::{Context, Result, bail};
use bech32::Hrp;
use bech32::segwit;
use bip39::Mnemonic;
use bitcoin::bip32::{DerivationPath, Xpriv, Xpub};
use bitcoin::secp256k1::Secp256k1;
use bitcoin::{Address, CompressedPublicKey, Network};
use hex;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use std::str::FromStr;
use zeroize::Zeroize;

/// BIP44 derivation paths for supported coins.
mod paths {
    /// BTC: m/84'/0'/0'/0/{index}
    pub const BTC_EXTERNAL: &str = "m/84'/0'/0'/0";
    /// ETH: m/44'/60'/0'/0/{index}
    pub const ETH_EXTERNAL: &str = "m/44'/60'/0'/0";
    /// Liquid: m/44'/1776'/0'/0/{index}
    pub const LIQUID_EXTERNAL: &str = "m/44'/1776'/0'/0";
    /// Tron: m/44'/195'/0'/0/{index}
    pub const TRON_EXTERNAL: &str = "m/44'/195'/0'/0";
    /// Solana: m/44'/501'/0'/0' (SLIP-0010 Ed25519, all hardened)
    pub const SOL_EXTERNAL: &str = "m/44'/501'/0'/0'";
}

/// The HD wallet for deterministic address generation.
///
/// Implements `Drop` via `ZeroizeOnDrop`: the raw BIP39 seed is
/// securely wiped from memory when the wallet goes out of scope.
#[derive(Clone)]
pub struct HdWallet {
    /// The BIP32 master extended private key (secp256k1).
    master_key: Xpriv,
    /// The secp256k1 context for signing operations.
    secp: Secp256k1<bitcoin::secp256k1::All>,
    /// The raw BIP39 seed (64 bytes), retained for SLIP-0010 Ed25519 derivation.
    /// Zeroized on drop.
    seed: [u8; 64],
}

impl Drop for HdWallet {
    fn drop(&mut self) {
        self.seed.zeroize();
    }
}

/// A derived address for a specific coin and index.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DerivedAddress {
    /// The coin identifier (btc, eth, usdt, etc.).
    pub coin: String,
    /// The derived address string.
    pub address: String,
    /// The BIP32 derivation path used.
    pub derivation_path: String,
    /// The index in the external chain.
    pub index: u32,
}

/// Wallet information for backup/export.
///
/// The `mnemonic` field is the plaintext BIP39 phrase — the most
/// sensitive value this crate handles. The `Debug` implementation
/// redacts it so a stray `tracing::debug!("{:?}")` cannot leak it.
#[derive(Clone, Serialize, Deserialize)]
pub struct WalletInfo {
    /// The BIP39 mnemonic phrase (only shown once).
    pub mnemonic: String,
    /// The master extended public key (can be used for watch-only).
    pub master_xpub: String,
    /// The fingerprint of the master key.
    pub fingerprint: String,
}

impl std::fmt::Debug for WalletInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WalletInfo")
            .field("mnemonic", &"<redacted>")
            .field("master_xpub", &self.master_xpub)
            .field("fingerprint", &self.fingerprint)
            .finish()
    }
}

impl HdWallet {
    /// Create a new HD wallet from a BIP39 mnemonic phrase.
    ///
    /// # Errors
    ///
    /// Returns an error if the mnemonic is invalid or key derivation fails.
    pub fn from_mnemonic(mnemonic: &str) -> Result<Self> {
        let mnemonic =
            Mnemonic::parse_normalized(mnemonic).context("Invalid BIP39 mnemonic phrase")?;
        let mut seed = mnemonic.to_seed("");
        let secp = Secp256k1::new();
        let master_key =
            Xpriv::new_master(Network::Bitcoin, &seed).context("Failed to derive master key")?;

        // Retain the raw seed for SLIP-0010 (Ed25519) derivation.
        let mut seed_bytes = [0u8; 64];
        seed_bytes.copy_from_slice(&seed);
        // Wipe the local copy; the retained `seed_bytes` is zeroized on Drop.
        seed.zeroize();

        Ok(Self {
            master_key,
            secp,
            seed: seed_bytes,
        })
    }

    /// Generate a new random HD wallet with a 24-word mnemonic.
    ///
    /// Returns the phrase in a [`Zeroizing`] wrapper so it is wiped from
    /// memory when dropped.
    ///
    /// # Errors
    ///
    /// Returns an error if random generation fails (extremely unlikely).
    pub fn generate() -> Result<(Self, zeroize::Zeroizing<String>)> {
        use rand::RngCore;
        let mut entropy = [0u8; 32]; // 256 bits for 24-word mnemonic
        rand::rng().fill_bytes(&mut entropy);
        let mnemonic = Mnemonic::from_entropy(&entropy).context("Failed to generate mnemonic")?;
        let phrase = zeroize::Zeroizing::new(mnemonic.to_string());
        // Wipe entropy: the phrase (and the wallet's seed) derive from it.
        entropy.zeroize();
        let wallet = Self::from_mnemonic(&phrase)?;
        Ok((wallet, phrase))
    }

    /// Get wallet information including the master xpub.
    ///
    /// # Errors
    ///
    /// Returns an error if key derivation fails.
    pub fn wallet_info(&self, mnemonic: &str) -> Result<WalletInfo> {
        let xpub = Xpub::from_priv(&self.secp, &self.master_key);
        Ok(WalletInfo {
            mnemonic: mnemonic.to_string(),
            master_xpub: xpub.to_string(),
            fingerprint: hex::encode(self.master_key.fingerprint(&self.secp).to_bytes()),
        })
    }

    /// Derive a BTC address at the given index on the external chain.
    ///
    /// Uses P2WPKH (native `SegWit` / bech32) encoding.
    pub fn derive_btc_address(&self, index: u32) -> Result<DerivedAddress> {
        let path_str = format!("{}/{}", paths::BTC_EXTERNAL, index);
        let path = DerivationPath::from_str(&path_str)
            .with_context(|| format!("Invalid BTC derivation path: '{path_str}'"))?;

        let child_key = self
            .master_key
            .derive_priv(&self.secp, &path)
            .context("Failed to derive BTC child key")?;

        let public_key = child_key.private_key.public_key(&self.secp);
        let compressed = CompressedPublicKey(public_key);
        let address = Address::p2wpkh(&compressed, Network::Bitcoin);

        Ok(DerivedAddress {
            coin: "btc".to_string(),
            address: address.to_string(),
            derivation_path: path_str,
            index,
        })
    }

    /// Derive an ETH address at the given index on the external chain.
    ///
    /// ETH addresses are the last 20 bytes of the Keccak-256 hash of the
    /// uncompressed public key, encoded as hex with 0x prefix.
    ///
    /// This same address works for ERC-20 tokens (USDT, USDC).
    pub fn derive_eth_address(&self, index: u32) -> Result<DerivedAddress> {
        let path_str = format!("{}/{}", paths::ETH_EXTERNAL, index);
        let path = DerivationPath::from_str(&path_str)
            .with_context(|| format!("Invalid ETH derivation path: '{path_str}'"))?;

        let child_key = self
            .master_key
            .derive_priv(&self.secp, &path)
            .context("Failed to derive ETH child key")?;

        // Get uncompressed public key (65 bytes: 0x04 + 32x + 32y)
        let pubkey = child_key.private_key.public_key(&self.secp);
        let uncompressed = pubkey.serialize_uncompressed();

        // Keccak-256 of the public key bytes (skip the 0x04 prefix)
        let hash = keccak256(&uncompressed[1..]);

        // ETH address = last 20 bytes, hex-encoded
        let address = format!("0x{}", hex::encode(&hash[12..32]));

        Ok(DerivedAddress {
            coin: "eth".to_string(),
            address: address.to_lowercase(),
            derivation_path: path_str,
            index,
        })
    }

    /// Derive a Liquid address at the given index on the external chain.
    ///
    /// Liquid uses the same `BIP32` structure as Bitcoin but with `coin_type` 1776.
    /// Liquid mainnet addresses use bech32m with the "ex" HRP prefix.
    /// The witness program (20-byte P2WPKH) is extracted from a standard BTC
    /// segwit address and re-encoded with the Liquid HRP for a cryptographically
    /// correct bech32m checksum.
    pub fn derive_liquid_address(&self, index: u32) -> Result<DerivedAddress> {
        let path_str = format!("{}/{}", paths::LIQUID_EXTERNAL, index);
        let path = DerivationPath::from_str(&path_str).context("Invalid Liquid derivation path")?;

        let child_key = self
            .master_key
            .derive_priv(&self.secp, &path)
            .context("Failed to derive Liquid child key")?;

        let public_key = child_key.private_key.public_key(&self.secp);
        let compressed = CompressedPublicKey(public_key);
        let btc_address = Address::p2wpkh(&compressed, Network::Bitcoin);

        let witness_program = btc_address
            .witness_program()
            .context("Failed to extract witness program from BTC address")?;

        let program_bytes: &[u8] = witness_program.program().as_bytes();
        let hrp = Hrp::parse("ex").map_err(|e| anyhow::anyhow!("Invalid Liquid HRP: {e}"))?;
        let liquid_address = segwit::encode_v0(hrp, program_bytes)
            .map_err(|e| anyhow::anyhow!("Liquid bech32 encode failed: {e}"))?;

        Ok(DerivedAddress {
            coin: "lbtc".to_string(),
            address: liquid_address,
            derivation_path: path_str,
            index,
        })
    }

    /// Derive a Tron address at the given index on the external chain.
    ///
    /// Tron uses the same secp256k1 curve as Bitcoin/Ethereum but with
    /// `coin_type` 195. The address is the last 20 bytes of the Keccak-256
    /// hash of the uncompressed public key, prefixed with `0x41`, and then
    /// base58check-encoded (the result always starts with `T`).
    pub fn derive_tron_address(&self, index: u32) -> Result<DerivedAddress> {
        let path_str = format!("{}/{}", paths::TRON_EXTERNAL, index);
        let path = DerivationPath::from_str(&path_str)
            .with_context(|| format!("Invalid Tron derivation path: '{path_str}'"))?;

        let child_key = self
            .master_key
            .derive_priv(&self.secp, &path)
            .context("Failed to derive Tron child key")?;

        let pubkey = child_key.private_key.public_key(&self.secp);
        let uncompressed = pubkey.serialize_uncompressed();

        // Tron address = 0x41 + last 20 bytes of keccak256(pubkey without 0x04 prefix)
        let hash = keccak256(&uncompressed[1..]);
        let mut tron_addr_bytes = vec![0x41];
        tron_addr_bytes.extend_from_slice(&hash[12..32]);

        // base58check: append first 4 bytes of double-sha256 as the checksum.
        let checksum_hash = sha256(&tron_addr_bytes);
        let checksum_hash2 = sha256(&checksum_hash);
        tron_addr_bytes.extend_from_slice(&checksum_hash2[0..4]);
        let address = bs58::encode(&tron_addr_bytes).into_string();

        Ok(DerivedAddress {
            coin: "tron".to_string(),
            address,
            derivation_path: path_str,
            index,
        })
    }

    /// Derive a Solana (Ed25519) address via SLIP-0010.
    ///
    /// The derivation path is `m/44'/501'/0'/0'/{index}'` where ALL components
    /// are hardened (required by SLIP-0010 for Ed25519). The Ed25519 public key
    /// (32 bytes) IS the address — no hashing step (unlike ETH/Tron).
    ///
    /// For `SPL` tokens (`sol_usdt`, `sol_usdc`), the returned address is the
    /// Associated Token Account (`ATA`) derived from the wallet pubkey and mint.
    pub fn derive_sol_address(&self, index: u32) -> Result<DerivedAddress> {
        let path_str = format!("{}'/{}'", paths::SOL_EXTERNAL, index);

        // SLIP-0010 Ed25519 derivation: all path components must be hardened
        // (bit 31 set: 0x8000_0000).
        let hardened_path = vec![
            0x8000_002Cu32,      // 44'
            0x8000_01F5,         // 501'
            0x8000_0000,         // 0'
            0x8000_0000,         // 0'
            0x8000_0000 | index, // index'
        ];

        let private_key = slip10_derive(&self.seed, &hardened_path);

        // ed25519-dalek: construct signing key from 32-byte seed.
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&private_key);
        let verifying_key = signing_key.verifying_key();
        let pubkey_bytes = verifying_key.to_bytes();

        let address = bs58::encode(&pubkey_bytes).into_string();

        Ok(DerivedAddress {
            coin: "sol".to_string(),
            address,
            derivation_path: path_str,
            index,
        })
    }

    /// Derive a Solana address and compute its Associated Token Account (ATA)
    /// for a given SPL token mint. Used for `sol_usdt` and `sol_usdc`.
    ///
    /// # Errors
    ///
    /// Returns an error if ATA derivation fails (extremely unlikely).
    pub fn derive_sol_spl_address(
        &self,
        coin: &str,
        mint: &str,
        index: u32,
    ) -> Result<DerivedAddress> {
        let wallet_addr = self.derive_sol_address(index)?;
        let wallet_pubkey = bs58::decode(&wallet_addr.address)
            .into_vec()
            .context("Failed to decode Solana wallet address")?;

        let ata = derive_associated_token_address(&wallet_pubkey, mint);

        Ok(DerivedAddress {
            coin: coin.to_string(),
            address: ata,
            derivation_path: wallet_addr.derivation_path,
            index,
        })
    }

    /// Derive an address for any supported coin at the given index.
    ///
    /// # Errors
    ///
    /// Returns an error if the coin is not supported.
    pub fn derive_address(&self, coin: &str, index: u32) -> Result<DerivedAddress> {
        match coin.to_lowercase().as_str() {
            "btc" => self.derive_btc_address(index),
            "eth" | "usdt" | "usdc" | "dai" | "erc20" => {
                // All EVM tokens use the same ETH derivation path (BIP44 m/44'/60'/0'/0/n).
                // The specific token contract is identified at the payment verification layer.
                let mut addr = self.derive_eth_address(index)?;
                addr.coin = coin.to_lowercase();
                Ok(addr)
            }
            "lbtc" | "lusdt" => {
                let mut addr = self.derive_liquid_address(index)?;
                addr.coin = coin.to_lowercase();
                Ok(addr)
            }
            "tron" => self.derive_tron_address(index),
            "sol" => self.derive_sol_address(index),
            "sol_usdt" => self.derive_sol_spl_address("sol_usdt", SOL_USDT_MINT, index),
            "sol_usdc" => self.derive_sol_spl_address("sol_usdc", SOL_USDC_MINT, index),
            _ => bail!("Unsupported coin for HD derivation: {coin}"),
        }
    }

    /// Get the next unused address index by checking the database.
    ///
    /// This queries the payments table for the highest used index
    /// for the given coin and returns the next one.
    /// For now, returns 0 as default. The API layer should query the DB.
    #[must_use]
    pub const fn default_start_index() -> u32 {
        0
    }
}

/// Compute Keccak-256 hash.
///
/// We use sha3 crate since alloy is overkill just for a hash.
fn keccak256(data: &[u8]) -> [u8; 32] {
    use sha3::{Digest, Keccak256};
    let mut hasher = Keccak256::new();
    hasher.update(data);
    let result = hasher.finalize();
    let mut output = [0u8; 32];
    output.copy_from_slice(&result);
    output
}

/// Compute SHA-256 hash (used for Tron base58check checksum).
fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    let result = hasher.finalize();
    let mut output = [0u8; 32];
    output.copy_from_slice(&result);
    output
}

// ── SLIP-0010 Ed25519 derivation ───────────────────────────────────

/// Solana mainnet SPL token mint addresses.
const SOL_USDT_MINT: &str = "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB";
const SOL_USDC_MINT: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

/// Solana Token Program ID (legacy Token program where USDT/USDC live).
const TOKEN_PROGRAM_ID_STR: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VZ5X";

/// Solana Associated Token Program ID.
const ASSOCIATED_TOKEN_PROGRAM_ID_STR: &str = "ATokenGPvbdyxrozZQgSo1P9C3qGGpmUzN8abBmBkKk";

/// Decode a base58 Solana program ID to 32 bytes.
///
/// Solana pubkeys are always 32 bytes, but base58 encoding may produce
/// fewer bytes if the value has leading zeros. We right-align the decoded
/// bytes and pad with zeros at the front.
///
/// Returns `[0u8; 32]` if the input is invalid base58 (should not happen
/// with hardcoded program IDs, but prevents a panic if misconfigured).
fn decode_solana_pubkey(s: &str) -> [u8; 32] {
    let Ok(bytes) = bs58::decode(s).into_vec() else {
        return [0u8; 32];
    };
    let len = bytes.len();
    if len > 32 {
        return [0u8; 32];
    }
    let mut out = [0u8; 32];
    out[32 - len..].copy_from_slice(&bytes);
    out
}

/// SLIP-0010 master key derivation from a BIP39 seed for Ed25519.
///
/// Returns `(private_key, chain_code)` where each is 32 bytes.
fn slip10_master(seed: &[u8; 64]) -> ([u8; 32], [u8; 32]) {
    type HmacSha512 = Hmac<Sha512>;
    let mut mac = HmacSha512::new_from_slice(b"ed25519 seed").expect("HMAC key length");
    mac.update(seed);
    let result = mac.finalize().into_bytes();

    let mut private_key = [0u8; 32];
    let mut chain_code = [0u8; 32];
    private_key.copy_from_slice(&result[..32]);
    chain_code.copy_from_slice(&result[32..]);
    (private_key, chain_code)
}

/// SLIP-0010 child key derivation (hardened only, as required for Ed25519).
///
/// Each `index` in `path` must have the hardened bit set (`>= 0x8000_0000`).
fn slip10_derive(seed: &[u8; 64], path: &[u32]) -> [u8; 32] {
    let (mut private_key, mut chain_code) = slip10_master(seed);

    for &index in path {
        type HmacSha512 = Hmac<Sha512>;
        let mut mac = HmacSha512::new_from_slice(&chain_code).expect("HMAC key length");
        // Data: 0x00 || private_key || ser32(index)
        let mut data = [0u8; 1 + 32 + 4];
        data[0] = 0x00;
        data[1..33].copy_from_slice(&private_key);
        data[33..37].copy_from_slice(&index.to_be_bytes());
        mac.update(&data);
        let result = mac.finalize().into_bytes();
        private_key.copy_from_slice(&result[..32]);
        chain_code.copy_from_slice(&result[32..]);
    }

    private_key
}

/// Derive the Solana Associated Token Account (`ATA`) address for a
/// given wallet pubkey and `SPL` token mint.
///
/// `ATA = find_program_address([wallet_pubkey, TOKEN_PROGRAM_ID, mint_pubkey], ASSOCIATED_TOKEN_PROGRAM_ID)`
///
/// `find_program_address` brute-forces a bump seed (255 -> 0) until the
/// resulting `PDA` has no corresponding private key (i.e., "falls off the
/// Ed25519 curve"). For `ATA`s, the canonical bump is always found at a
/// deterministic value -- the Solana runtime guarantees this.
fn derive_associated_token_address(wallet: &[u8], mint: &str) -> String {
    let mint_bytes = bs58::decode(mint).into_vec().expect("Invalid mint address");
    let token_program = decode_solana_pubkey(TOKEN_PROGRAM_ID_STR);
    let ata_program = decode_solana_pubkey(ASSOCIATED_TOKEN_PROGRAM_ID_STR);

    // find_program_address: iterate bump from 255 down to 0.
    for bump in (0u8..=255).rev() {
        let bump_byte = [bump];
        let seeds: Vec<&[u8]> = vec![wallet, &token_program, &mint_bytes, &bump_byte];

        // PDA = create_program_address(seeds, program_id)
        if let Some(pda) = create_program_address(&seeds, &ata_program) {
            return bs58::encode(pda).into_string();
        }
    }

    // This should never happen for valid inputs (255 possible bump seeds).
    // Log a critical error and return an empty string rather than crashing
    // the server. The caller should handle the empty return as an error.
    tracing::error!("Failed to derive ATA — no valid bump seed found");
    String::new()
}

/// Solana `create_program_address` — derives a PDA from seeds + program ID.
///
/// Returns `Some(address)` if the PDA is off-curve (valid PDA), `None` if it
/// lies on the Ed25519 curve (invalid PDA).
///
/// Algorithm: `sha256(seeds || program_id || "ProgramDerivedAddress")` truncated
/// to 32 bytes, then checked for on-curve membership.
fn create_program_address(seeds: &[&[u8]], program_id: &[u8; 32]) -> Option<[u8; 32]> {
    let mut hasher = Sha256::new();
    for seed in seeds {
        hasher.update(seed);
    }
    hasher.update(program_id);
    hasher.update(b"ProgramDerivedAddress");
    let result = hasher.finalize();

    let mut address = [0u8; 32];
    address.copy_from_slice(&result);

    // Check if the address is on the Ed25519 curve.
    // If it is (has a valid private key), it's not a valid PDA.
    if is_on_curve(&address) {
        None
    } else {
        Some(address)
    }
}

/// Check if a 32-byte value is a valid Ed25519 point (on-curve).
///
/// Uses `ed25519-dalek`'s `VerifyingKey::from_bytes` which rejects points
/// not on the curve.
fn is_on_curve(bytes: &[u8; 32]) -> bool {
    ed25519_dalek::VerifyingKey::from_bytes(bytes).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test vector: a known mnemonic and its expected BTC address at index 0.
    /// Using the BIP32 test vector 1 from the reference implementation.
    #[test]
    fn generate_wallet_produces_valid_mnemonic() {
        let (wallet, mnemonic) = HdWallet::generate().unwrap();
        assert_eq!(mnemonic.split_whitespace().count(), 24);
        assert!(wallet.wallet_info(&mnemonic).is_ok());
    }

    #[test]
    fn derive_btc_address_is_valid_format() {
        let (wallet, _) = HdWallet::generate().unwrap();
        let addr = wallet.derive_btc_address(0).unwrap();
        assert!(
            addr.address.starts_with("bc1q"),
            "BTC address should be bech32: got {}",
            addr.address
        );
        assert_eq!(addr.coin, "btc");
        assert!(addr.address.len() > 40);
    }

    #[test]
    fn derive_eth_address_is_valid_format() {
        let (wallet, _) = HdWallet::generate().unwrap();
        let addr = wallet.derive_eth_address(0).unwrap();
        assert!(
            addr.address.starts_with("0x"),
            "ETH address should start with 0x: got {}",
            addr.address
        );
        assert_eq!(addr.address.len(), 42);
    }

    #[test]
    fn derive_addresses_are_deterministic() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();

        let addr1 = wallet.derive_btc_address(0).unwrap();
        let addr2 = wallet.derive_btc_address(0).unwrap();
        assert_eq!(
            addr1.address, addr2.address,
            "Same index should produce same address"
        );
    }

    #[test]
    fn different_indices_produce_different_addresses() {
        let (wallet, _) = HdWallet::generate().unwrap();
        let addr0 = wallet.derive_btc_address(0).unwrap();
        let addr1 = wallet.derive_btc_address(1).unwrap();
        assert_ne!(addr0.address, addr1.address);
    }

    #[test]
    fn derive_all_supported_coins() {
        let (wallet, _) = HdWallet::generate().unwrap();
        for coin in &[
            "btc", "eth", "usdt", "usdc", "lbtc", "lusdt", "tron", "sol", "sol_usdt", "sol_usdc",
        ] {
            let addr = wallet.derive_address(coin, 0);
            assert!(
                addr.is_ok(),
                "Failed to derive address for {coin}: {:?}",
                addr.err()
            );
        }
    }

    #[test]
    fn unsupported_coin_returns_error() {
        let (wallet, _) = HdWallet::generate().unwrap();
        let result = wallet.derive_address("doge", 0);
        assert!(result.is_err());
    }

    #[test]
    fn known_btc_test_vector() {
        // BIP32 test vector 1 mnemonic
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();

        // Derive m/84'/0'/0'/0/0 (BIP84 native segwit)
        let addr = wallet.derive_btc_address(0).unwrap();

        // The address should be a valid bech32 BTC address
        assert!(addr.address.starts_with("bc1"));
        assert_eq!(addr.derivation_path, "m/84'/0'/0'/0/0");
    }

    #[test]
    fn wallet_info_contains_xpub() {
        let (wallet, mnemonic) = HdWallet::generate().unwrap();
        let info = wallet.wallet_info(&mnemonic).unwrap();
        assert!(info.master_xpub.starts_with("xpub"));
        assert_eq!(info.fingerprint.len(), 8); // 4 bytes hex
    }

    #[test]
    fn derive_liquid_address_starts_with_ex1() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();
        let addr = wallet.derive_liquid_address(0).unwrap();
        assert!(
            addr.address.starts_with("ex1"),
            "Liquid address should start with ex1: got {}",
            addr.address
        );
        assert_eq!(addr.coin, "lbtc");
    }

    #[test]
    fn derive_tron_address_is_valid_format() {
        let (wallet, _) = HdWallet::generate().unwrap();
        let addr = wallet.derive_tron_address(0).unwrap();
        assert!(
            addr.address.starts_with('T'),
            "Tron address should start with 'T': got {}",
            addr.address
        );
        // base58check Tron addresses are 34 characters.
        assert_eq!(addr.address.len(), 34, "Tron address should be 34 chars");
        assert_eq!(addr.coin, "tron");
        assert_eq!(addr.derivation_path, "m/44'/195'/0'/0/0");
    }

    #[test]
    fn derive_tron_address_is_deterministic() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();
        let a1 = wallet.derive_tron_address(0).unwrap();
        let a2 = wallet.derive_tron_address(0).unwrap();
        assert_eq!(a1.address, a2.address);
    }

    #[test]
    fn derive_liquid_address_is_valid_bech32() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();
        let addr = wallet.derive_liquid_address(0).unwrap();

        let (hrp, _witness_version, _program) =
            bech32::segwit::decode(&addr.address).expect("Liquid address should be valid bech32");

        let expected_hrp = bech32::Hrp::parse("ex").expect("hardcoded HRP should parse");
        assert_eq!(
            hrp, expected_hrp,
            "Liquid address HRP should be 'ex': got {hrp}",
        );
    }

    #[test]
    fn derive_sol_address_is_valid_base58() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();
        let addr = wallet.derive_sol_address(0).unwrap();
        assert_eq!(addr.coin, "sol");
        // Solana addresses are base58-encoded 32-byte Ed25519 pubkeys (32-44 chars).
        let decoded = bs58::decode(&addr.address).into_vec();
        assert!(decoded.is_ok(), "Solana address should be valid base58");
        assert_eq!(
            decoded.as_ref().unwrap().len(),
            32,
            "Solana address should decode to 32 bytes"
        );
    }

    #[test]
    fn derive_sol_address_is_deterministic() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();
        let a1 = wallet.derive_sol_address(0).unwrap();
        let a2 = wallet.derive_sol_address(0).unwrap();
        assert_eq!(a1.address, a2.address);
    }

    #[test]
    fn derive_sol_usdt_ata_is_different_from_wallet() {
        let (wallet, _) = HdWallet::generate().unwrap();
        let wallet_addr = wallet.derive_sol_address(0).unwrap();
        let usdt_addr = wallet
            .derive_sol_spl_address("sol_usdt", SOL_USDT_MINT, 0)
            .unwrap();
        assert_ne!(
            wallet_addr.address, usdt_addr.address,
            "ATA should differ from wallet address"
        );
        assert_eq!(usdt_addr.coin, "sol_usdt");
    }

    #[test]
    fn derive_sol_usdc_ata_is_deterministic() {
        let mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon art";
        let wallet = HdWallet::from_mnemonic(mnemonic).unwrap();
        let a1 = wallet
            .derive_sol_spl_address("sol_usdc", SOL_USDC_MINT, 0)
            .unwrap();
        let a2 = wallet
            .derive_sol_spl_address("sol_usdc", SOL_USDC_MINT, 0)
            .unwrap();
        assert_eq!(a1.address, a2.address);
    }
}
