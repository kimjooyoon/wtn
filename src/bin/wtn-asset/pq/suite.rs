use super::{ALGORITHM, DOMAIN, KEY, Result, SIGNATURE, Trust, Value, json};
use aws_lc_rs::{
    kem::{AlgorithmId, ML_KEM_1024},
    signature::{ML_DSA_65, ML_DSA_87, UnparsedPublicKey},
};

pub(super) const NEXT: &str = "wtn.native.ml-dsa-87.1";
pub(super) const DSA: &str = "ML-DSA-87";
pub(super) const KEM: &str = "wtn.transport.ml-kem-1024.1";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Suite {
    Archive,
    Category5,
}

impl Suite {
    pub(super) fn from(trust: &Trust) -> Result<Self> {
        match (trust.version.as_str(), trust.algorithm.as_str()) {
            (DOMAIN, ALGORITHM) => Ok(Self::Archive),
            (NEXT, DSA) => Ok(Self::Category5),
            _ => Err("pq_algorithm"),
        }
    }

    pub(super) fn sizes(self) -> (usize, usize) {
        match self {
            Self::Archive => (KEY, SIGNATURE),
            Self::Category5 => (2592, 4627),
        }
    }

    pub(super) fn verify(self, key: &[u8], msg: &[u8], sig: &[u8]) -> Result<()> {
        let algorithm = match self {
            Self::Archive => &ML_DSA_65,
            Self::Category5 => &ML_DSA_87,
        };
        UnparsedPublicKey::new(algorithm, key).verify(msg, sig).map_err(|_| "pq_signature")
    }
}

pub(super) fn profile() -> Value {
    json!({"provider":"aws-lc-rs","fips_validated_module":null,
        "signatures":{"standard":"FIPS 204","fields":["id","algorithm","category","public_key_B","signature_B"],
          "suites":[[DOMAIN,ALGORITHM,3,KEY,SIGNATURE],[NEXT,DSA,5,2592,4627]],
          "first_retiring":DOMAIN,"first_incoming":NEXT,"mixed_roles":false,"downgrade":false},
        "key_establishment":{"id":KEM,"standard":"FIPS 203","algorithm":"ML-KEM-1024","category":5,
          "library_available":ML_KEM_1024.id()==AlgorithmId::MlKem1024,
          "public_key_B":1568,"ciphertext_B":1568,"used_for_signatures":false,"negotiated":null,"active":false},
        "activation":false,"authority":[]})
}
