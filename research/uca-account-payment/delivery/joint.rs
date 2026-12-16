// Compiled only by build.py --compare, inside hpke_recovery.
impl RecoveryIpa {
    fn one(
        public: &[u128; 9],
        epoch: u64,
        secret: &[u8; 241],
    ) -> Result<(RecoveryCircuit<true>, [Fp; 9]), Error> {
        // SINGLE_CONSTRUCTOR
        Ok((circuit, inputs))
    }
    pub fn joint(
        &self,
        rows: &[[u128; 9]; 3],
        epochs: [u64; 3],
        secrets: [&[u8; 241]; 3],
    ) -> Result<Vec<u8>, Error> {
        let mut circuits = Vec::new();
        let mut values = Vec::new();
        for i in 0..3 {
            let (c, v) = Self::one(&rows[i], epochs[i], secrets[i])?;
            circuits.push(c);
            values.push(v);
        }
        // PINNED_KEY
        let columns = values.iter().map(|v| [v.as_slice()]).collect::<Vec<_>>();
        let instances = columns.iter().map(|c| c.as_slice()).collect::<Vec<_>>();
        let mut t = Blake2bWrite::<_, EqAffine, Challenge255<_>>::init(Vec::new());
        plonk::create_proof(
            &self.0.params,
            pk,
            &circuits,
            &instances,
            rand_core::OsRng,
            &mut t,
        )?;
        let proof = t.finalize();
        if !self.verify_joint(rows, &proof) {
            return Err(Error::Synthesis);
        }
        Ok(proof)
    }
    pub fn verify_joint(&self, rows: &[[u128; 9]; 3], proof: &[u8]) -> bool {
        let Ok(values) = rows.iter().map(instances).collect::<Result<Vec<_>, _>>() else {
            return false;
        };
        let columns = values.iter().map(|v| [v.as_slice()]).collect::<Vec<_>>();
        let inputs = columns.iter().map(|c| c.as_slice()).collect::<Vec<_>>();
        let mut r = proof;
        let mut t = Blake2bRead::<_, EqAffine, Challenge255<_>>::init(&mut r);
        plonk::verify_proof(
            &self.0.params,
            &self.0.vk,
            SingleVerifier::new(&self.0.params),
            &inputs,
            &mut t,
        )
        .is_ok()
            && r.is_empty()
    }
}
