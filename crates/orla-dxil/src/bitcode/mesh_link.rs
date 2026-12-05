use super::{Const, Module, Op, V};

/// Which signature an instruction's constant element operand indexes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Interface {
    PixelInput,
    VertexOutput,
    PrimitiveOutput,
}

impl Interface {
    fn matches(self, function: &str) -> Option<bool> {
        let op = function.strip_prefix("dx.op.")?.split('.').next()?;
        let signature = match op {
            "loadInput" | "attributeAtVertex" | "evalCentroid" | "evalSampleIndex"
            | "evalSnapped" => Self::PixelInput,
            "storeVertexOutput" => Self::VertexOutput,
            "storePrimitiveOutput" => Self::PrimitiveOutput,
            // These operations use resources, arithmetic, execution state,
            // topology or the pixel output signature. None index these three
            // interfaces. Keep unknown operations on the original pipeline.
            "annotateHandle"
            | "atomicBinOp"
            | "atomicCompareExchange"
            | "binary"
            | "bufferLoad"
            | "bufferStore"
            | "cbufferLoadLegacy"
            | "createHandleFromBinding"
            | "createHandleFromHeap"
            | "discard"
            | "emitIndices"
            | "flattenedThreadIdInGroup"
            | "getDimensions"
            | "groupId"
            | "isHelperLane"
            | "legacyF16ToF32"
            | "legacyF32ToF16"
            | "quadOp"
            | "quadReadLaneAt"
            | "rawBufferLoad"
            | "rawBufferStore"
            | "sample"
            | "sampleBias"
            | "sampleCmp"
            | "sampleCmpLevelZero"
            | "sampleGrad"
            | "sampleLevel"
            | "setMeshOutputCounts"
            | "storeOutput"
            | "tertiary"
            | "textureGather"
            | "textureGatherCmp"
            | "textureLoad"
            | "textureStore"
            | "threadId"
            | "threadIdInGroup"
            | "unary"
            | "unaryBits"
            | "waveActiveBallot"
            | "waveActiveBit"
            | "waveActiveOp"
            | "waveGetLaneIndex"
            | "waveReadLaneAt"
            | "waveReadLaneFirst" => return Some(false),
            _ => return None,
        };
        Some(signature == self)
    }
}

impl Module {
    /// Accesses in live blocks after optimization. A dynamic column makes the
    /// whole element live. A dynamic element ID makes any removal unsafe.
    pub fn signature_accesses(
        &self,
        interface: Interface,
        count: usize,
    ) -> Option<Vec<(u32, usize)>> {
        let mut found = Vec::new();
        for block in &self.blocks {
            for &index in &block.body {
                let Op::Call(f, args) = &self.insts[index as usize].op else {
                    continue;
                };
                if !interface.matches(&self.funcs[*f as usize].name)? {
                    continue;
                }
                let V::Const(c) = *args.get(1)? else {
                    return None;
                };
                let Const::Int(id) = self.consts[c as usize].1 else {
                    return None;
                };
                let id = usize::try_from(id).ok().filter(|&i| i < count)?;
                found.push((index, id));
            }
        }
        Some(found)
    }

    /// Kept instructions retain their symbolic SSA IDs. Removed instructions
    /// are void mesh stores; all pixel reads must have a surviving element.
    pub fn remap_signature(
        &mut self,
        interface: Interface,
        accesses: &[(u32, usize)],
        remap: &[Option<u32>],
    ) -> bool {
        if interface == Interface::PixelInput && accesses.iter().any(|&(_, id)| remap[id].is_none())
        {
            return false;
        }
        let mut removed = std::collections::HashSet::new();
        for &(index, id) in accesses {
            if let Some(mapped) = remap[id] {
                if mapped as usize != id {
                    let operand = self.i32(mapped);
                    if let Op::Call(_, args) = &mut self.insts[index as usize].op {
                        args[1] = operand;
                    }
                }
            } else {
                removed.insert(index);
            }
        }
        if !removed.is_empty() {
            for block in &mut self.blocks {
                block.body.retain(|index| !removed.contains(index));
            }
        }
        true
    }
}
