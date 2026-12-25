//! The block registry: assigns runtime ids to block types and states.

use super::{BlockDef, BlockShape, BlockState, BlockTypeId, LIGHT_STEPS, RenderLayer};
use crate::names::{NameError, NameTable, is_valid_id};
use std::fmt::Write as _;

#[derive(Debug, thiserror::Error)]
pub enum BlockRegistryError {
    #[error("block id `{0}` is reserved")]
    Reserved(String),
    #[error("block names: {0}")]
    Name(#[from] NameError),
    #[error("block `{block}`: property `{property}` must have at least one value")]
    EmptyProperty { block: String, property: String },
    #[error("block `{block}`: duplicate property `{property}`")]
    DuplicateProperty { block: String, property: String },
    #[error("block `{block}`: duplicate value `{value}` for property `{property}`")]
    DuplicatePropertyValue { block: String, property: String, value: String },
    #[error("block `{0}`: light and light_absorption must be 0–15")]
    BadLight(String),
    #[error("block `{0}`: hardness must be finite")]
    BadHardness(String),
    #[error("block `{0}` cannot be both solid and liquid")]
    SolidLiquid(String),
    #[error("block `{0}` is opaque, so its render layer must be Solid")]
    OpaqueNotSolid(String),
    #[error("too many block states (limit {})", u16::MAX)]
    TooManyStates,
}

/// A registered block type with its state layout.
#[derive(Debug)]
pub struct BlockType {
    pub def: BlockDef,
    first_state: u16,
    state_count: u16,
    /// Mixed-radix stride of each property, parallel to `def.properties`.
    strides: Vec<u16>,
}

impl BlockType {
    pub fn default_state(&self) -> BlockState {
        BlockState(self.first_state)
    }

    pub fn state_count(&self) -> u16 {
        self.state_count
    }

    /// Iterates all states of this block type.
    pub fn states(&self) -> impl Iterator<Item = BlockState> + use<> {
        (self.first_state..self.first_state + self.state_count).map(BlockState)
    }

    fn property_index(&self, name: &str) -> Option<usize> {
        self.def.properties.iter().position(|(n, _)| n == name)
    }

    fn value_index(&self, state: BlockState, prop: usize) -> usize {
        let offset = state.0 - self.first_state;
        let len = self.def.properties[prop].1.len() as u16;
        ((offset / self.strides[prop]) % len) as usize
    }
}

/// Hot per-state data, packed into 6 bytes for meshing and lighting loops.
#[derive(Copy, Clone, Debug)]
struct StateInfo {
    block: BlockTypeId,
    flags: u8,
    /// Emitted light level, 0–15.
    emission: u8,
    /// Light absorbed, in steps of 1/LIGHT_STEPS of a level (all light for opaque blocks).
    absorption: u8,
}

impl StateInfo {
    const OPAQUE: u8 = 1;
    const SOLID: u8 = 2;
    const VISIBLE: u8 = 4;
    /// Bits 3–4: render layer.
    const LAYER_SHIFT: u8 = 3;
    const LIQUID: u8 = 32;

    #[inline]
    fn has(self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// All registered block types and states. Immutable after construction; share via `Arc`.
#[derive(Debug)]
pub struct BlockRegistry {
    types: Vec<BlockType>,
    names: NameTable<BlockTypeId>,
    /// Indexed by `BlockState`.
    states: Vec<StateInfo>,
}

impl BlockRegistry {
    /// Builds a registry. `air` and `missing` are added automatically as types 0 and 1.
    pub fn new(defs: impl IntoIterator<Item = BlockDef>) -> Result<Self, BlockRegistryError> {
        let mut reg = BlockRegistry { types: Vec::new(), names: NameTable::default(), states: Vec::new() };
        reg.add(BlockDef::builtin_air())?;
        reg.add(BlockDef::builtin_missing())?;
        for def in defs {
            if def.id == "air" || def.id == "missing" {
                return Err(BlockRegistryError::Reserved(def.id));
            }
            reg.add(def)?;
        }
        Ok(reg)
    }

    fn add(&mut self, def: BlockDef) -> Result<(), BlockRegistryError> {
        if def.light > 15 || !(0.0..=15.0).contains(&def.light_absorption) {
            return Err(BlockRegistryError::BadLight(def.id));
        }
        if !def.hardness.is_finite() {
            return Err(BlockRegistryError::BadHardness(def.id));
        }

        let mut strides = Vec::with_capacity(def.properties.len());
        let mut count: u32 = 1;
        for (i, (name, values)) in def.properties.iter().enumerate() {
            if !is_valid_id(name) {
                return Err(BlockRegistryError::Name(NameError::Invalid(name.clone())));
            }
            if values.is_empty() {
                return Err(BlockRegistryError::EmptyProperty { block: def.id.clone(), property: name.clone() });
            }
            if def.properties[..i].iter().any(|(n, _)| n == name) {
                return Err(BlockRegistryError::DuplicateProperty { block: def.id.clone(), property: name.clone() });
            }
            for (j, value) in values.iter().enumerate() {
                if !is_valid_id(value) {
                    return Err(BlockRegistryError::Name(NameError::Invalid(value.clone())));
                }
                if values[..j].iter().any(|v| v == value) {
                    return Err(BlockRegistryError::DuplicatePropertyValue {
                        block: def.id.clone(),
                        property: name.clone(),
                        value: value.clone(),
                    });
                }
            }
            strides.push(count as u16);
            count = count
                .checked_mul(values.len() as u32)
                .filter(|&c| c <= u16::MAX as u32)
                .ok_or(BlockRegistryError::TooManyStates)?;
        }

        let first_state = self.states.len() as u32;
        if first_state + count > u16::MAX as u32 {
            return Err(BlockRegistryError::TooManyStates);
        }

        let type_id = BlockTypeId(self.types.len() as u16);
        self.names.insert(&def.id, &def.aliases, type_id)?;
        let mut flags = 0;
        if def.opaque {
            flags |= StateInfo::OPAQUE;
        }
        if def.solid {
            flags |= StateInfo::SOLID;
        }
        if def.shape != BlockShape::None {
            flags |= StateInfo::VISIBLE;
        }
        let layer = def.render_layer();
        if def.opaque && layer != RenderLayer::Solid {
            return Err(BlockRegistryError::OpaqueNotSolid(def.id));
        }
        flags |= (layer as u8) << StateInfo::LAYER_SHIFT;
        if def.liquid {
            if def.solid {
                return Err(BlockRegistryError::SolidLiquid(def.id));
            }
            flags |= StateInfo::LIQUID;
        }
        let absorption = if def.opaque { 15.0 } else { def.light_absorption };
        let absorption = (absorption * LIGHT_STEPS as f32).round() as u8;
        let info = StateInfo { block: type_id, flags, emission: def.light, absorption };
        self.states.extend(std::iter::repeat_n(info, count as usize));
        self.types.push(BlockType { def, first_state: first_state as u16, state_count: count as u16, strides });
        Ok(())
    }

    // --- lookups ------------------------------------------------------------------------------

    pub fn types(&self) -> &[BlockType] {
        &self.types
    }

    /// Iterates block types with their ids.
    pub fn iter(&self) -> impl Iterator<Item = (BlockTypeId, &BlockType)> {
        self.types.iter().enumerate().map(|(i, t)| (BlockTypeId(i as u16), t))
    }

    pub fn state_count(&self) -> usize {
        self.states.len()
    }

    #[inline]
    pub fn is_valid_state(&self, state: BlockState) -> bool {
        state.index() < self.states.len()
    }

    pub fn block_type(&self, id: BlockTypeId) -> &BlockType {
        &self.types[id.index()]
    }

    /// Looks up a block type by id or alias.
    pub fn type_by_name(&self, name: &str) -> Option<BlockTypeId> {
        self.names.get(name)
    }

    /// Default state of the named block. Panics if it doesn't exist; meant for code that refers
    /// to blocks known to be defined (e.g. world generation), resolved once at startup.
    pub fn default_state_of(&self, name: &str) -> BlockState {
        let id = self.type_by_name(name).unwrap_or_else(|| panic!("unknown block `{name}`"));
        self.block_type(id).default_state()
    }

    #[inline]
    pub fn type_of(&self, state: BlockState) -> BlockTypeId {
        self.states[state.index()].block
    }

    #[inline]
    pub fn def_of(&self, state: BlockState) -> &BlockDef {
        &self.types[self.type_of(state).index()].def
    }

    #[inline]
    pub fn is_opaque(&self, state: BlockState) -> bool {
        self.states[state.index()].has(StateInfo::OPAQUE)
    }

    #[inline]
    pub fn is_solid(&self, state: BlockState) -> bool {
        self.states[state.index()].has(StateInfo::SOLID)
    }

    #[inline]
    pub fn is_liquid(&self, state: BlockState) -> bool {
        self.states[state.index()].has(StateInfo::LIQUID)
    }

    #[inline]
    pub fn is_visible(&self, state: BlockState) -> bool {
        self.states[state.index()].has(StateInfo::VISIBLE)
    }

    #[inline]
    pub fn render_layer(&self, state: BlockState) -> RenderLayer {
        match (self.states[state.index()].flags >> StateInfo::LAYER_SHIFT) & 3 {
            0 => RenderLayer::Solid,
            1 => RenderLayer::Cutout,
            _ => RenderLayer::Translucent,
        }
    }

    #[inline]
    pub fn light_emission(&self, state: BlockState) -> u8 {
        self.states[state.index()].emission
    }

    /// Light lost (beyond the normal 1 level per block) when light enters this block, in steps
    /// of 1/[`LIGHT_STEPS`] of a level. 15 levels for opaque blocks.
    #[inline]
    pub fn light_absorption(&self, state: BlockState) -> u8 {
        self.states[state.index()].absorption
    }

    // --- properties ---------------------------------------------------------------------------

    /// Value of a property of `state`, if the block has that property.
    pub fn property(&self, state: BlockState, name: &str) -> Option<&str> {
        let ty = &self.types[self.type_of(state).index()];
        let p = ty.property_index(name)?;
        Some(&ty.def.properties[p].1[ty.value_index(state, p)])
    }

    /// `state` with one property changed. `None` if the property or value doesn't exist.
    pub fn with_property(&self, state: BlockState, name: &str, value: &str) -> Option<BlockState> {
        let ty = &self.types[self.type_of(state).index()];
        let p = ty.property_index(name)?;
        let new = ty.def.properties[p].1.iter().position(|v| v == value)? as u16;
        let old = ty.value_index(state, p) as u16;
        Some(BlockState(state.0 - old * ty.strides[p] + new * ty.strides[p]))
    }

    // --- names --------------------------------------------------------------------------------

    /// Stable textual name of a state: `id` or `id[prop=value,...]`. Used for persistence.
    pub fn state_name(&self, state: BlockState) -> String {
        let ty = &self.types[self.type_of(state).index()];
        let mut s = ty.def.id.clone();
        if !ty.def.properties.is_empty() {
            s.push('[');
            for (i, (name, values)) in ty.def.properties.iter().enumerate() {
                if i > 0 {
                    s.push(',');
                }
                let _ = write!(s, "{}={}", name, values[ty.value_index(state, i)]);
            }
            s.push(']');
        }
        s
    }

    /// Parses a state name produced by [`state_name`](Self::state_name), leniently:
    /// unknown blocks become `missing`, unknown properties are ignored and unknown values fall
    /// back to the default. The flag is `false` if anything had to be substituted.
    pub fn parse_state(&self, name: &str) -> (BlockState, bool) {
        let (id, props) = match name.split_once('[') {
            Some((id, rest)) => (id, rest.strip_suffix(']').unwrap_or(rest)),
            None => (name, ""),
        };
        let Some(ty_id) = self.type_by_name(id) else {
            return (self.block_type(BlockTypeId::MISSING).default_state(), false);
        };
        let mut state = self.block_type(ty_id).default_state();
        let mut exact = true;
        for kv in props.split(',').filter(|s| !s.is_empty()) {
            match kv.split_once('=').and_then(|(k, v)| self.with_property(state, k, v)) {
                Some(s) => state = s,
                None => exact = false,
            }
        }
        (state, exact)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockTypeId;

    fn def(src: &str) -> BlockDef {
        ron::from_str(src).unwrap()
    }

    fn registry() -> BlockRegistry {
        BlockRegistry::new([
            def(r#"(id: "stone", name: "Stone", textures: All("stone"))"#),
            def(r#"(id: "log", name: "Log", aliases: ["old_log"],
                    properties: [("axis", ["y", "x", "z"]), ("bark", ["no", "yes"])])"#),
            def(r#"(id: "glass", name: "Glass", opaque: false)"#),
        ])
        .unwrap()
    }

    #[test]
    fn builtins_and_flags() {
        let r = registry();
        assert_eq!(r.type_of(BlockState::AIR), BlockTypeId::AIR);
        assert!(!r.is_opaque(BlockState::AIR) && !r.is_visible(BlockState::AIR));
        let stone = r.default_state_of("stone");
        assert!(r.is_opaque(stone) && r.is_solid(stone));
        let glass = r.default_state_of("glass");
        assert!(!r.is_opaque(glass) && r.is_solid(glass));
        assert_eq!(r.state_count(), 1 + 1 + 1 + 6 + 1);
    }

    #[test]
    fn properties_roundtrip() {
        let r = registry();
        let log = r.default_state_of("log");
        assert_eq!(r.property(log, "axis"), Some("y"));
        let x = r.with_property(log, "axis", "x").unwrap();
        let xb = r.with_property(x, "bark", "yes").unwrap();
        assert_eq!(r.property(xb, "axis"), Some("x"));
        assert_eq!(r.property(xb, "bark"), Some("yes"));
        assert_eq!(r.state_name(xb), "log[axis=x,bark=yes]");
        for s in r.block_type(r.type_of(log)).states() {
            assert_eq!(r.parse_state(&r.state_name(s)), (s, true));
        }
        assert!(r.with_property(log, "axis", "w").is_none());
    }

    #[test]
    fn lenient_parsing() {
        let r = registry();
        let (s, exact) = r.parse_state("old_log[axis=z,colour=red]");
        assert!(!exact);
        assert_eq!(r.property(s, "axis"), Some("z"));
        let (s, exact) = r.parse_state("unobtainium");
        assert!(!exact);
        assert_eq!(r.type_of(s), BlockTypeId::MISSING);
    }

    #[test]
    fn rejects_bad_definitions() {
        assert!(matches!(BlockRegistry::new([def(r#"(id: "air", name: "x")"#)]), Err(BlockRegistryError::Reserved(_))));
        assert!(matches!(
            BlockRegistry::new([def(r#"(id: "a", name: "x")"#), def(r#"(id: "b", name: "x", aliases: ["a"])"#)]),
            Err(BlockRegistryError::Name(NameError::Duplicate(_)))
        ));
        assert!(matches!(
            BlockRegistry::new([def(r#"(id: "A", name: "x")"#)]),
            Err(BlockRegistryError::Name(NameError::Invalid(_)))
        ));
    }
}
