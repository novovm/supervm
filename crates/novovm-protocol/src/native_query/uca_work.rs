use super::{archive::bytes, Hash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_SPEC_BYTES: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UcaProofJob {
    pub id: Hash,
    #[serde(with = "spec_bytes")]
    pub spec: Vec<u8>,
}

impl UcaProofJob {
    pub fn new(spec: Vec<u8>) -> Result<Self, &'static str> {
        if !(1..=MAX_SPEC_BYTES).contains(&spec.len()) {
            return Err("UCA proof work spec size");
        }
        Ok(Self {
            id: job_id(&spec),
            spec,
        })
    }
}

fn job_id(spec: &[u8]) -> Hash {
    let mut hash = Sha256::new();
    hash.update(b"NOVOVM/UCA/PROOF-WORK/v1");
    hash.update(spec);
    hash.finalize().into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UcaProofRequest {
    Capacity,
    Submit(UcaProofJob),
    Status(Hash),
}

impl UcaProofRequest {
    pub(super) fn is_valid(&self) -> bool {
        match self {
            Self::Capacity => true,
            Self::Submit(job) => {
                (1..=MAX_SPEC_BYTES).contains(&job.spec.len()) && job.id == job_id(&job.spec)
            }
            Self::Status(id) => *id != [0; 32],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UcaProofStatus {
    Capacity { available: u32, completion_us: u64 },
    Pending,
    Complete(Hash),
    Unknown,
}

impl UcaProofStatus {
    pub(super) fn matches(&self, request: &UcaProofRequest) -> bool {
        match (request, self) {
            (UcaProofRequest::Capacity, Self::Capacity { .. }) => true,
            (
                UcaProofRequest::Submit(_) | UcaProofRequest::Status(_),
                Self::Pending | Self::Unknown,
            ) => true,
            (UcaProofRequest::Submit(_) | UcaProofRequest::Status(_), Self::Complete(digest)) => {
                *digest != [0; 32]
            }
            _ => false,
        }
    }
}

mod spec_bytes {
    use super::*;
    pub fn serialize<S: serde::Serializer>(value: &[u8], encoder: S) -> Result<S::Ok, S::Error> {
        bytes::serialize(value, encoder)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<Vec<u8>, D::Error> {
        bytes::deserialize_bounded::<D, 1, MAX_SPEC_BYTES>(decoder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_query::{
        decode, decode_response, encode, Answer, Frame, Query, Request, Response,
    };

    #[test]
    fn work_uses_its_own_wire_and_pins_the_spec_and_reply() {
        let mut job = UcaProofJob::new(vec![0x81; MAX_SPEC_BYTES]).unwrap();
        let request = Request {
            session: [7; 32],
            sequence: 1,
            query: Query::UcaProofWork(UcaProofRequest::Submit(job.clone())),
        };
        let frame = Frame::Request(request.clone());
        let wire = encode(frame.clone()).unwrap();
        assert_eq!(decode(&wire).unwrap(), frame);
        let mut old = wire;
        old[..8].copy_from_slice(b"NVQARC10");
        assert!(decode(&old).is_err());
        let answer = |status| {
            Frame::Response(Response {
                request: request.clone(),
                answer: Answer::UcaProofWork(status),
            })
        };
        let reply = encode(answer(UcaProofStatus::Complete([3; 32]))).unwrap();
        assert!(decode_response(&reply, &request).unwrap().is_some());
        assert!(encode(answer(UcaProofStatus::Complete([0; 32]))).is_err());
        assert!(encode(answer(UcaProofStatus::Capacity {
            available: 3,
            completion_us: 1
        }))
        .is_err());
        job.spec[0] ^= 1;
        assert!(encode(Frame::Request(Request {
            query: Query::UcaProofWork(UcaProofRequest::Submit(job)),
            ..request
        }))
        .is_err());
    }
}
