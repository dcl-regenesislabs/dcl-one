//! A signed off-chain marketplace trade (public_nft_order / public_item_order)
//! as the trades read serializes it (`TradeIn`), its on-chain form
//! (`SolTrade`) and the EIP-712 digest its signer signs (`trade_digest`).
use crate::evm::eip712::{
    domain_separator_salted, hash_array_of_structs, hash_dynamic, struct_hash, typed_data_digest,
    word_address, word_u64, word_u256,
};
use alloy_primitives::{Address, B256, address};
use alloy_sol_types::sol;
use serde::{Deserialize, Serialize};

pub const OFFCHAIN_MARKETPLACE_POLYGON: Address =
    address!("0x540fb08eDb56AaE562864B390542C97F562825BA");

pub const OFFCHAIN_MARKETPLACE_EIP712_NAME: &str = "DecentralandMarketplacePolygon";
pub const OFFCHAIN_MARKETPLACE_EIP712_VERSION: &str = "1.0.0";

pub const MANA_POLYGON: Address = address!("0xA1c57f48F0Deb89f569dFbE6E2B7f46D33606fD4");

sol! {
    #[derive(Debug)]
    struct SolExternalCheck {
        address contractAddress;
        bytes4 selector;
        bytes value;
        bool required;
    }

    #[derive(Debug)]
    struct SolChecks {
        uint256 uses;
        uint256 expiration;
        uint256 effective;
        bytes32 salt;
        uint256 contractSignatureIndex;
        uint256 signerSignatureIndex;
        bytes32 allowedRoot;
        bytes32[] allowedProof;
        SolExternalCheck[] externalChecks;
    }

    #[derive(Debug)]
    struct SolAsset {
        uint256 assetType;
        address contractAddress;
        uint256 value;
        address beneficiary;
        bytes extra;
    }

    #[derive(Debug)]
    struct SolTrade {
        address signer;
        bytes signature;
        SolChecks checks;
        SolAsset[] sent;
        SolAsset[] received;
    }
}

const EXTERNAL_CHECK_TYPE_HASH: [u8; 32] =
    hex_literal("8d4afe924d276922e1a624d4cc4d5b316cb369a5d290db2fae6417ec282d01f8");

const CHECKS_TYPE_HASH: [u8; 32] =
    hex_literal("cae85973b802c2104c84d94b18a0a8a13a0576322547fe2fab563e83849ce641");

const ASSET_WO_BENEFICIARY_TYPE_HASH: [u8; 32] =
    hex_literal("7be57332caf51c5f0f0fa0e7c362534d22d81c0bee1ffac9b573acd336e032bd");

const ASSET_TYPE_HASH: [u8; 32] =
    hex_literal("e5f9e1ebc316d1bde562c77f47da7dc2cccb903eb04f9b82e29212b96f9e57e1");

const TRADE_TYPE_HASH: [u8; 32] =
    hex_literal("1bb41340c6ec0467bb14b59212e1189437e71660f2ef919bda2be2f2065dfe6c");

const fn hex_val(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("bad hex in const"),
    }
}

const fn hex_literal(s: &str) -> [u8; 32] {
    let bytes = s.as_bytes();
    assert!(bytes.len() == 64, "const hex literal must be 32 bytes");
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = (hex_val(bytes[2 * i]) << 4) | hex_val(bytes[2 * i + 1]);
        i += 1;
    }
    out
}

fn hash_external_checks(checks: &[SolExternalCheck]) -> [u8; 32] {
    let members: Vec<[u8; 32]> = checks
        .iter()
        .map(|c| {
            let mut selector = [0u8; 32];
            selector[..4].copy_from_slice(c.selector.as_slice());
            struct_hash(
                EXTERNAL_CHECK_TYPE_HASH,
                &[
                    word_address(c.contractAddress),
                    selector,
                    hash_dynamic(&c.value),
                    word_u64(u64::from(c.required)),
                ],
            )
        })
        .collect();
    hash_array_of_structs(&members)
}

fn hash_checks(c: &SolChecks) -> [u8; 32] {
    struct_hash(
        CHECKS_TYPE_HASH,
        &[
            word_u256(c.uses),
            word_u256(c.expiration),
            word_u256(c.effective),
            c.salt.0,
            word_u256(c.contractSignatureIndex),
            word_u256(c.signerSignatureIndex),
            c.allowedRoot.0,
            hash_external_checks(&c.externalChecks),
        ],
    )
}

fn hash_assets(assets: &[SolAsset], with_beneficiary: bool) -> [u8; 32] {
    let members: Vec<[u8; 32]> = assets
        .iter()
        .map(|a| {
            let mut fields = vec![
                word_u256(a.assetType),
                word_address(a.contractAddress),
                word_u256(a.value),
                hash_dynamic(&a.extra),
            ];
            if with_beneficiary {
                fields.push(word_address(a.beneficiary));
            }
            struct_hash(
                if with_beneficiary {
                    ASSET_TYPE_HASH
                } else {
                    ASSET_WO_BENEFICIARY_TYPE_HASH
                },
                &fields,
            )
        })
        .collect();
    hash_array_of_structs(&members)
}

pub fn hash_trade(t: &SolTrade) -> B256 {
    B256::from(struct_hash(
        TRADE_TYPE_HASH,
        &[
            hash_checks(&t.checks),
            hash_assets(&t.sent, false),
            hash_assets(&t.received, true),
        ],
    ))
}

fn domain_separator(chain_id: u64, verifying_contract: Address) -> B256 {
    B256::from(domain_separator_salted(
        OFFCHAIN_MARKETPLACE_EIP712_NAME,
        OFFCHAIN_MARKETPLACE_EIP712_VERSION,
        verifying_contract,
        word_u64(chain_id),
    ))
}

pub fn trade_digest(t: &SolTrade, chain_id: u64, verifying_contract: Address) -> B256 {
    B256::from(typed_data_digest(
        domain_separator(chain_id, verifying_contract).0,
        hash_trade(t).0,
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeChecksIn {
    pub uses: u64,
    pub expiration: i64,
    pub effective: i64,
    pub salt: String,
    pub contract_signature_index: u64,
    pub signer_signature_index: u64,
    #[serde(default)]
    pub allowed_root: Option<String>,
    #[serde(default)]
    pub allowed_proof: Option<Vec<String>>,
    #[serde(default)]
    pub external_checks: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeAssetIn {
    pub asset_type: i64,
    pub contract_address: String,
    #[serde(default)]
    pub amount: Option<String>,
    #[serde(default)]
    pub token_id: Option<String>,
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub extra: Option<String>,
    #[serde(default)]
    pub beneficiary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TradeIn {
    pub id: String,
    pub signer: String,
    pub signature: String,
    #[serde(rename = "type")]
    pub trade_type: String,
    #[serde(default)]
    pub network: Option<String>,
    #[serde(default)]
    pub chain_id: Option<u64>,
    pub checks: TradeChecksIn,
    pub sent: Vec<TradeAssetIn>,
    pub received: Vec<TradeAssetIn>,
    #[serde(default)]
    pub contract: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{Bytes, U256, keccak256};

    const SIGNER: Address = address!("0x02d0bb59a5f04a12d883751dc1605e15b4959b7e");
    const SIGNATURE: &str = "2860a680deb41ba57ee26d6972c21d49d6cca25c74613ca04b9ed15d48a154f205fd3554d71836277e9d3f0143a62afad6f5c1636a7cd3d8f691dc4b0d8ccd011b";

    /// A real mainnet `public_nft_order` (token 283 of
    /// 0xe9e86941b23fbe9d8f4dd0c5b7e5f89722936878 for 1 MANA) in its on-chain
    /// form: seconds for its times, the salt left-padded to 32 bytes.
    fn golden() -> SolTrade {
        let mut salt = [0u8; 32];
        salt[27..].copy_from_slice(&[0x19, 0x9a, 0x40, 0x82, 0xc5]);
        SolTrade {
            signer: SIGNER,
            signature: Bytes::from(hex::decode(SIGNATURE).unwrap()),
            checks: SolChecks {
                uses: U256::from(1u64),
                expiration: U256::from(1_798_783_200u64),
                effective: U256::from(1_733_927_535u64),
                salt: B256::from(salt),
                contractSignatureIndex: U256::ZERO,
                signerSignatureIndex: U256::ZERO,
                allowedRoot: B256::ZERO,
                allowedProof: vec![],
                externalChecks: vec![],
            },
            sent: vec![SolAsset {
                assetType: U256::from(3u64),
                contractAddress: address!("0xe9e86941b23fbe9d8f4dd0c5b7e5f89722936878"),
                value: U256::from(283u64),
                beneficiary: Address::ZERO,
                extra: Bytes::new(),
            }],
            received: vec![SolAsset {
                assetType: U256::from(1u64),
                contractAddress: MANA_POLYGON,
                value: U256::from(1_000_000_000_000_000_000u64),
                beneficiary: SIGNER,
                extra: Bytes::new(),
            }],
        }
    }

    #[test]
    fn type_hash_constants_match_their_type_strings() {
        assert_eq!(
            EXTERNAL_CHECK_TYPE_HASH,
            keccak256(
                "ExternalCheck(address contractAddress,bytes4 selector,bytes value,bool required)"
            )
            .0
        );
        assert_eq!(
            CHECKS_TYPE_HASH,
            keccak256("Checks(uint256 uses,uint256 expiration,uint256 effective,bytes32 salt,uint256 contractSignatureIndex,uint256 signerSignatureIndex,bytes32 allowedRoot,ExternalCheck[] externalChecks)ExternalCheck(address contractAddress,bytes4 selector,bytes value,bool required)").0
        );
        assert_eq!(
            ASSET_WO_BENEFICIARY_TYPE_HASH,
            keccak256("AssetWithoutBeneficiary(uint256 assetType,address contractAddress,uint256 value,bytes extra)").0
        );
        assert_eq!(
            ASSET_TYPE_HASH,
            keccak256("Asset(uint256 assetType,address contractAddress,uint256 value,bytes extra,address beneficiary)").0
        );
        assert_eq!(
            TRADE_TYPE_HASH,
            keccak256("Trade(Checks checks,AssetWithoutBeneficiary[] sent,Asset[] received)Asset(uint256 assetType,address contractAddress,uint256 value,bytes extra,address beneficiary)AssetWithoutBeneficiary(uint256 assetType,address contractAddress,uint256 value,bytes extra)Checks(uint256 uses,uint256 expiration,uint256 effective,bytes32 salt,uint256 contractSignatureIndex,uint256 signerSignatureIndex,bytes32 allowedRoot,ExternalCheck[] externalChecks)ExternalCheck(address contractAddress,bytes4 selector,bytes value,bool required)").0
        );
    }

    #[test]
    fn golden_digest_recovers_the_real_mainnet_signer() {
        let digest = trade_digest(&golden(), 137, OFFCHAIN_MARKETPLACE_POLYGON);
        assert_eq!(
            hex::encode(digest),
            "d4d6a86e2a1f0ab327b88353ef9cbd59ddde578a73fdcc176d8b07564c6f7718"
        );
        let recovered =
            crate::auth::recover_address_from_digest(&digest.0, &format!("0x{SIGNATURE}")).unwrap();
        assert_eq!(recovered.parse::<Address>().unwrap(), SIGNER);
        assert_eq!(
            hex::encode(keccak256(hex::decode(SIGNATURE).unwrap())),
            "7a97bfb784c3559a5a7d251ea3889a124d7a91803c717d6674dfc2a3c95f91a8"
        );
    }

    #[test]
    fn domain_and_trade_struct_hashes_are_pinned() {
        let trade = golden();
        assert_eq!(
            [
                hex::encode(domain_separator(137, OFFCHAIN_MARKETPLACE_POLYGON)),
                hex::encode(hash_trade(&trade)),
                hex::encode(hash_checks(&trade.checks)),
                hex::encode(hash_assets(&trade.sent, false)),
                hex::encode(hash_assets(&trade.received, true)),
            ],
            [
                "a509f87b8ee4b49969808cb8527697d8da141375b18ecb1277a1515f16d0e88e",
                "3e5acb2423f9af536fefed3d3b067845a81623c2cf7e99fde70e397481a1e1f0",
                "0b7d526d2229d2cd09e3be1201750907225a779532a699ec365f5be1c555b77d",
                "8aa8471cd75aafba06f4b6fd26acb056a8eb8fd171042316b2d45cba91e7f473",
                "4336bd23b882b9c591e502df1c4c3fac042d445494f95e62dd5d66b4fc88eab4",
            ]
            .map(String::from)
        );
    }
}
