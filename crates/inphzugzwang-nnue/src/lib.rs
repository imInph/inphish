//! Inference for the SFNNv20 network `nn-f12a5c2e781c` of Stockfish's development build
//! `84eda064`, bundled in the binary. Three feature sets feed one accumulator per
//! perspective: K32H3 piece squares, threats of one piece on another, and pairs of pawns
//! on the same or neighbouring files. The arithmetic follows that build exactly, so for
//! any position the value equals what it computes with the same network.

use std::mem::MaybeUninit;
use std::sync::{Arc, OnceLock};

use inphzugzwang_core::{
    between, bishop_attacks, king_attacks, knight_attacks, pawn_attacks, rook_attacks, Bitboard,
    Color, Dirty, Piece, PieceType, Position, Square, THREAT_ADDED,
};

/// Width of one perspective's accumulator.
pub const HALF: usize = 1024;
/// Layer-stack keys: piece-count band, queens, pawn layout and officers. A network
/// stores fewer stacks and maps each key to one of them.
const RAW_STACKS: usize = 192;
/// Features per king bucket: ten piece kinds and the kings, by 64 squares.
const PIECE_SQUARES: usize = 11 * 64;
/// Piece-square features of one block, for 32 king buckets.
const PSQ_BLOCK: usize = 32 * PIECE_SQUARES;
/// Blocks by heavy material: no rook or queen, rooks or queens but no enemy queen, an
/// enemy queen.
const BLOCKS: usize = 3;
const PSQ_INPUTS: usize = BLOCKS * PSQ_BLOCK;
const THREAT_INPUTS: usize = 59_808;
/// Unordered pairs of 96 pawn identities: two colours by the 48 squares of ranks 2 to 7.
const PAIR_INPUTS: usize = 96 * 95 / 2;
/// Threat and pawn-pair features share one weight table, pairs after threats.
const EXTRA_INPUTS: usize = THREAT_INPUTS + PAIR_INPUTS;
const FC0_OUTPUTS: usize = 32;
const FC1_INPUTS: usize = 2 * FC0_OUTPUTS;
const FC1_OUTPUTS: usize = 32;
const FC2_INPUTS: usize = FC1_INPUTS + 2 * FC1_OUTPUTS;
const VERSION: u32 = 0x6A44_8AFA;
const NETWORK_HASH: u32 = 0x9A4F_CB66;
const STACK_TABLE_HASH: u32 = 0x5A7A_B1E5;
const TRANSFORMER_HASH: u32 = 0xA306_0B95;
const STACK_HASH: u32 = 0x6333_7116;
const WEIGHT_SCALE_BITS: u32 = 6;
/// Upper bound of simultaneously active threat or pawn-pair features, as in Stockfish.
const MAX_EXTRA: usize = 256;
/// Capacity for the threat and pawn-pair features one move changes for a perspective:
/// the most threat changes a move records (a move recording more refreshes instead) and
/// the pairs of the two pawns a move can take off the board or move, 17 each at most.
const CHANGES: usize = inphzugzwang_core::THREAT_CAPACITY + 2 * 17;
/// Capacity for the threats or pawn pairs around the squares one move changes, in the
/// tests that compare positions before and after.
#[cfg(test)]
const TOUCHING: usize = 128;
/// Accumulators the stack holds, above the most plies a search reaches.
const STACK_DEPTH: usize = 256;
const PIECE_KINDS: [PieceType; 6] = [
    PieceType::Pawn,
    PieceType::Knight,
    PieceType::Bishop,
    PieceType::Rook,
    PieceType::Queen,
    PieceType::King,
];

/// The network is kept in two parts below GitHub's file size limit; the build script
/// joins them.
const NET: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/nn-f12a5c2e781c.nnue"));

/// One of the layer stacks after the feature transformer.
struct Stack {
    fc0_bias: [i32; FC0_OUTPUTS],
    /// Stored by groups of four inputs: for each group, each output's four weights.
    fc0_weights: Box<[i8]>,
    fc1_bias: [i32; FC1_OUTPUTS],
    fc1_weights: Box<[i8]>,
    fc2_bias: i32,
    fc2_weights: [i8; FC2_INPUTS],
}

pub struct Network {
    feature_bias: Box<[i16]>,
    feature_weights: Box<[i8]>,
    extra_weights: Box<[i8]>,
    stacks: Box<[Stack]>,
    /// The stored stack for each layer-stack key.
    stack_index: [u16; RAW_STACKS],
}

/// Feature-transformer sums for both perspectives, indexed by colour.
#[derive(Clone)]
pub struct Accumulator {
    pub values: [[i16; HALF]; 2],
}

impl Default for Accumulator {
    fn default() -> Self {
        Self {
            values: [[0; HALF]; 2],
        }
    }
}

/// The network's output in Stockfish's internal units, for the side to move.
pub struct Output {
    pub positional: i32,
}

impl Output {
    /// The development build's `Eval::evaluate`: the output scaled up with the material
    /// left, damped by the fifty-move counter and kept below the tablebase range.
    pub fn evaluation(&self, position: &Position) -> i32 {
        let pawns = (position.pieces(Color::White, PieceType::Pawn)
            | position.pieces(Color::Black, PieceType::Pawn))
        .count() as i64;
        let material = 521 * pawns + i64::from(non_pawn_material(position));
        let value = self.positional;
        let value = value + (material * i64::from(value) / 90_649) as i32;
        let value = value - value * position.halfmove_clock() as i32 / 189;
        value.clamp(-31_506, 31_506)
    }
}

/// Knights, bishops, rooks and queens of both sides at Stockfish's middlegame values.
pub fn non_pawn_material(position: &Position) -> i32 {
    side_material(position, Color::White) + side_material(position, Color::Black)
}

/// Knights, bishops, rooks and queens of one side at Stockfish's middlegame values.
fn side_material(position: &Position, color: Color) -> i32 {
    const VALUES: [(PieceType, i32); 4] = [
        (PieceType::Knight, 781),
        (PieceType::Bishop, 825),
        (PieceType::Rook, 1276),
        (PieceType::Queen, 2538),
    ];
    VALUES
        .iter()
        .map(|&(kind, value)| position.pieces(color, kind).count() as i32 * value)
        .sum()
}

/// A short list of threat or pawn-pair features in a perspective-free encoding. Items
/// beyond its capacity are dropped and mark it as overflowed.
#[derive(Clone)]
struct List<const N: usize> {
    len: usize,
    overflowed: bool,
    items: [MaybeUninit<u32>; N],
}

impl<const N: usize> List<N> {
    fn new() -> Self {
        Self {
            len: 0,
            overflowed: false,
            // SAFETY: an array of `MaybeUninit` needs no initialisation; built as one
            // uninitialised array it costs nothing, where repeated elements are zeroed.
            items: unsafe { MaybeUninit::<[MaybeUninit<u32>; N]>::uninit().assume_init() },
        }
    }

    fn clear(&mut self) {
        self.len = 0;
        self.overflowed = false;
    }

    fn push(&mut self, item: u32) {
        if self.len == N {
            self.overflowed = true;
            return;
        }
        self.items[self.len].write(item);
        self.len += 1;
    }

    /// Adds `item` when it is below `limit`, without a branch. The caller keeps within
    /// the capacity.
    fn push_below(&mut self, item: u32, limit: u32) {
        debug_assert!(self.len < N);
        // SAFETY: the caller keeps the list within its capacity.
        unsafe { self.items.get_unchecked_mut(self.len) }.write(item);
        self.len += usize::from(item < limit);
    }

    fn as_slice(&self) -> &[u32] {
        // SAFETY: the first `len` items were written by `push`.
        unsafe { std::slice::from_raw_parts(self.items.as_ptr().cast(), self.len) }
    }
}

/// Starts loading the threat or pawn-pair weight row of `feature`, if it has one.
#[inline(always)]
fn prefetch_row(weights: &[i8], feature: u32) {
    let offset = feature as usize * HALF;
    if offset >= weights.len() {
        return;
    }
    let row = weights[offset..].as_ptr();
    #[cfg(target_arch = "x86_64")]
    // SAFETY: prefetching has no effect on memory and the pointer is valid.
    unsafe {
        std::arch::x86_64::_mm_prefetch(row, std::arch::x86_64::_MM_HINT_T2);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: as above.
    unsafe {
        std::arch::asm!(
            "prfm pldl3keep, [{0}]",
            in(reg) row,
            options(nostack, readonly, preserves_flags)
        );
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = row;
}

/// Stockfish's piece numbering: 1 to 6 for White's pawn to king, 9 to 14 for Black's.
fn code(piece: Piece) -> usize {
    8 * piece.color.index() + piece.kind.index() + 1
}

fn square(index: usize) -> Square {
    Square::new((index % 8) as u8, (index / 8) as u8)
}

/// Squares a piece of `code` attacks from `from` on an empty board.
fn pseudo_attacks(code: usize, from: Square) -> Bitboard {
    let color = if code < 8 { Color::White } else { Color::Black };
    match code & 7 {
        1 => pawn_attacks(color, from),
        2 => knight_attacks(from),
        3 => bishop_attacks(from, Bitboard::EMPTY),
        4 => rook_attacks(from, Bitboard::EMPTY),
        5 => bishop_attacks(from, Bitboard::EMPTY) | rook_attacks(from, Bitboard::EMPTY),
        6 => king_attacks(from),
        _ => Bitboard::EMPTY,
    }
}

/// Threat index tables built as Stockfish 19 builds them at compile time.
struct ThreatTables {
    /// [attacker][attacked][from < to]: the attacker-and-target base, or `THREAT_INPUTS`
    /// for pairs that are not features.
    base: [[[u32; 2]; 16]; 16],
    /// [attacker][from]: attacks of that piece from all lower squares.
    offsets: [[u32; 64]; 16],
    /// [attacker][from][to]: attacks from `from` on squares below `to`.
    below: Box<[[[u8; 64]; 64]; 16]>,
}

fn threat_tables() -> &'static ThreatTables {
    static TABLES: OnceLock<ThreatTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        const PIECES: [usize; 12] = [1, 2, 3, 4, 5, 6, 9, 10, 11, 12, 13, 14];
        // Kinds a threat from each kind may target, pawns to queens, and the number of
        // them over both colours.
        const MAP: [[i32; 6]; 6] = [
            [-1, 0, -1, 1, -1, -1],
            [0, 1, 2, 3, 4, -1],
            [0, 1, 2, 3, -1, -1],
            [0, 1, 2, 3, -1, -1],
            [0, 1, 2, 3, 4, -1],
            [-1, -1, -1, -1, -1, -1],
        ];
        const TARGETS: [i64; 7] = [0, 4, 10, 8, 8, 10, 0];
        let mut offsets = [[0_u32; 64]; 16];
        let mut helpers = [(0_i64, 0_i64); 16];
        let mut cumulative = 0;
        for piece in PIECES {
            let mut per_piece = 0;
            for (from, offset) in offsets[piece].iter_mut().enumerate() {
                *offset = per_piece as u32;
                if piece & 7 != 1 || (8..56).contains(&from) {
                    per_piece += i64::from(pseudo_attacks(piece, square(from)).count());
                }
            }
            helpers[piece] = (per_piece, cumulative);
            cumulative += TARGETS[piece & 7] * per_piece;
        }
        let mut base = [[[THREAT_INPUTS as u32; 2]; 16]; 16];
        for attacker in PIECES {
            for attacked in PIECES {
                let (attacker_kind, attacked_kind) = (attacker & 7, attacked & 7);
                let map = MAP[attacker_kind - 1][attacked_kind - 1];
                if map < 0 {
                    continue;
                }
                let other_colour = attacker ^ attacked == 8;
                let semi_excluded =
                    attacker_kind == attacked_kind && (other_colour || attacker_kind != 1);
                let (per_piece, cumulative) = helpers[attacker];
                let feature = cumulative
                    + ((attacked >> 3) as i64 * (TARGETS[attacker_kind] / 2) + i64::from(map))
                        * per_piece;
                base[attacker][attacked][0] = feature as u32;
                if !semi_excluded {
                    base[attacker][attacked][1] = feature as u32;
                }
            }
        }
        let mut below = Box::new([[[0_u8; 64]; 64]; 16]);
        for piece in PIECES {
            for from in 0..64 {
                let attacks = pseudo_attacks(piece, square(from)).0;
                for to in 0..64 {
                    below[piece][from][to] = (attacks & ((1_u64 << to) - 1)).count_ones() as u8;
                }
            }
        }
        ThreatTables {
            base,
            offsets,
            below,
        }
    })
}

/// A threat as attacker code, attacker square, target square and target code.
fn encode_threat(attacker: usize, from: Square, to: Square, attacked: usize) -> u32 {
    ((from.index() as u32) << 16)
        | ((to.index() as u32) << 8)
        | ((attacker as u32) << 4)
        | attacked as u32
}

/// The threat and pawn-pair features mirror the board as the piece-square features do,
/// so that the perspective's king stands on files e to h, and rotate it for Black.
fn extra_orientation(perspective: Color, king: Square) -> usize {
    (if king.file() < 4 { 7 } else { 0 }) ^ (56 * perspective.index())
}

/// Feature indices of encoded threats and pawn pairs for one perspective.
struct Indexer {
    tables: &'static ThreatTables,
    orientation: usize,
    perspective: usize,
}

impl Indexer {
    fn new(perspective: Color, king: Square) -> Self {
        Self {
            tables: threat_tables(),
            orientation: extra_orientation(perspective, king),
            perspective: perspective.index(),
        }
    }

    /// The threat's feature, or `None` when the network has no feature for it.
    fn threat(&self, threat: u32) -> Option<u32> {
        let index = self.threat_index(threat);
        (index < THREAT_INPUTS as u32).then_some(index)
    }

    /// The threat's feature, or `THREAT_INPUTS` or more when the network has none.
    fn threat_index(&self, threat: u32) -> u32 {
        let from = ((threat >> 16) & 63) as usize ^ self.orientation;
        let to = ((threat >> 8) & 63) as usize ^ self.orientation;
        let swap = 8 * self.perspective;
        let attacker = ((threat >> 4) & 15) as usize ^ swap;
        let attacked = (threat & 15) as usize ^ swap;
        self.tables.base[attacker][attacked][usize::from(from < to)]
            + self.tables.offsets[attacker][from]
            + u32::from(self.tables.below[attacker][from][to])
    }

    fn pair(&self, pair: u32) -> u32 {
        let id = |square: u32, colour: u32| {
            48 * (colour as usize ^ self.perspective) + (square as usize ^ self.orientation) - 8
        };
        let a = id((pair >> 16) & 63, (pair >> 1) & 1);
        let b = id((pair >> 8) & 63, pair & 1);
        let (high, low) = (a.max(b), a.min(b));
        (THREAT_INPUTS + high * (high - 1) / 2 + low) as u32
    }

    /// Features of the listed threats and pawn pairs.
    fn features<const N: usize>(&self, threats: &[u32], pairs: &[u32], out: &mut List<N>) {
        for &threat in threats {
            if let Some(feature) = self.threat(threat) {
                out.push(feature);
            }
        }
        for &pair in pairs {
            out.push(self.pair(pair));
        }
    }
}

/// Pieces of each kind of both colours.
fn kinds(position: &Position) -> [Bitboard; 6] {
    PIECE_KINDS
        .map(|kind| position.pieces(Color::White, kind) | position.pieces(Color::Black, kind))
}

/// Adds every threat of the piece on `from`: pawns threaten knights and rooks, knights
/// and queens every piece but kings, bishops and rooks every piece but queens and kings.
/// With `through` set, only threats from, onto or through its squares are kept.
fn push_threats<const N: usize>(
    position: &Position,
    kinds: &[Bitboard; 6],
    from: Square,
    through: Option<Bitboard>,
    list: &mut List<N>,
) {
    let Some(piece) = position.piece_at(from) else {
        return;
    };
    let occupied = position.occupied();
    let [pawns, knights, bishops, rooks, queens, _] = *kinds;
    let (attacks, targets) = match piece.kind {
        PieceType::Pawn => (pawn_attacks(piece.color, from), knights | rooks),
        PieceType::Knight => (
            knight_attacks(from),
            pawns | knights | bishops | rooks | queens,
        ),
        PieceType::Bishop => (
            bishop_attacks(from, occupied),
            pawns | knights | bishops | rooks,
        ),
        PieceType::Rook => (
            rook_attacks(from, occupied),
            pawns | knights | bishops | rooks,
        ),
        PieceType::Queen => (
            bishop_attacks(from, occupied) | rook_attacks(from, occupied),
            pawns | knights | bishops | rooks | queens,
        ),
        PieceType::King => return,
    };
    for to in attacks & targets {
        if let Some(changed) = through {
            let touches = changed.contains(from)
                || changed.contains(to)
                || (between(from, to) & changed) != Bitboard::EMPTY;
            if !touches {
                continue;
            }
        }
        let attacked = position.piece_at(to).expect("target is occupied");
        list.push(encode_threat(code(piece), from, to, code(attacked)));
    }
}

/// Every active threat.
fn all_threats(position: &Position) -> List<MAX_EXTRA> {
    let kinds = kinds(position);
    let mut list = List::new();
    for from in position.occupied() {
        push_threats(position, &kinds, from, None, &mut list);
    }
    list
}

#[cfg(test)]
/// Active threats from, onto or through the `changed` squares, sorted since attackers
/// and their targets are visited in square order. A threat whose
/// squares and the squares between them are all unchanged is the same before and after a
/// move, so comparing these lists before and after gives exactly the threats it changes.
fn touching_threats(position: &Position, changed: Bitboard) -> List<TOUCHING> {
    let kinds = kinds(position);
    let [_, knights, bishops, rooks, queens, _] = kinds;
    let occupied = position.occupied();
    let mut attackers = occupied & changed;
    for square in changed {
        attackers = attackers
            | (pawn_attacks(Color::Black, square) & position.pieces(Color::White, PieceType::Pawn))
            | (pawn_attacks(Color::White, square) & position.pieces(Color::Black, PieceType::Pawn))
            | (knight_attacks(square) & knights)
            | (bishop_attacks(square, occupied) & (bishops | queens))
            | (rook_attacks(square, occupied) & (rooks | queens));
    }
    let mut list = List::new();
    for from in attackers {
        push_threats(position, &kinds, from, Some(changed), &mut list);
    }
    debug_assert!(list.as_slice().is_sorted());
    list
}

/// Squares of ranks 2 to 7 on the file of `square` and its neighbours, other than itself.
fn pair_band(square: Square) -> Bitboard {
    const FILE_A: u64 = 0x0101_0101_0101_0101;
    const INNER_RANKS: u64 = 0x00FF_FFFF_FFFF_FF00;
    let file = FILE_A << square.file();
    let files = file | ((file << 1) & !FILE_A) | ((file >> 1) & !(FILE_A << 7));
    Bitboard(files & INNER_RANKS & !square.bit().0)
}

/// A pawn pair as its lower square and colour and its higher square and colour.
fn encode_pair(position: &Position, a: Square, b: Square) -> u32 {
    let (low, high) = if a.index() < b.index() {
        (a, b)
    } else {
        (b, a)
    };
    let colour = |square: Square| position.piece_at(square).expect("pawn").color.index() as u32;
    ((low.index() as u32) << 16) | ((high.index() as u32) << 8) | (colour(low) << 1) | colour(high)
}

fn all_pairs(position: &Position) -> List<MAX_EXTRA> {
    let pawns = position.pieces(Color::White, PieceType::Pawn)
        | position.pieces(Color::Black, PieceType::Pawn);
    let mut list = List::new();
    for a in pawns {
        for b in pair_band(a) & pawns {
            if a.index() < b.index() {
                list.push(encode_pair(position, a, b));
            }
        }
    }
    list
}

/// Passes on the pawn pairs among `pawns`, each colour's pawns, with a pawn on a
/// `changed` square, encoded as `encode_pair` does.
fn changed_pairs(pawns: [Bitboard; 2], changed: Bitboard, mut out: impl FnMut(u32)) {
    let all = pawns[0] | pawns[1];
    let colour = |square: Square| u32::from(pawns[1].contains(square));
    for a in all & changed {
        for b in pair_band(a) & all {
            if !changed.contains(b) || a.index() < b.index() {
                let (low, high) = if a.index() < b.index() {
                    (a, b)
                } else {
                    (b, a)
                };
                out(((low.index() as u32) << 16)
                    | ((high.index() as u32) << 8)
                    | (colour(low) << 1)
                    | colour(high));
            }
        }
    }
}

#[cfg(test)]
/// Items of sorted `before` missing from sorted `after`, and the reverse.
fn difference(before: &[u32], after: &[u32]) -> (List<TOUCHING>, List<TOUCHING>) {
    let (mut gone, mut new) = (List::new(), List::new());
    let (mut i, mut j) = (0, 0);
    while i < before.len() || j < after.len() {
        match (before.get(i), after.get(j)) {
            (Some(&x), Some(&y)) if x == y => {
                i += 1;
                j += 1;
            }
            (Some(&x), Some(&y)) if x < y => {
                gone.push(x);
                i += 1;
            }
            (Some(&x), None) => {
                gone.push(x);
                i += 1;
            }
            (_, Some(&y)) => {
                new.push(y);
                j += 1;
            }
            (None, None) => unreachable!(),
        }
    }
    (gone, new)
}

/// Accumulators last computed for each perspective, block and king square, with the
/// pieces they were computed for. A king move refreshes the piece-square part from the entry
/// for its new square by adding and removing only the pieces that differ, instead of
/// summing every piece; the threat and pawn-pair parts are then summed afresh.
pub struct RefreshCache {
    entries: Box<[CacheEntry]>,
}

#[derive(Clone)]
struct CacheEntry {
    values: [i16; HALF],
    pieces: [[Bitboard; 6]; 2],
}

impl RefreshCache {
    pub fn new() -> Self {
        Self::for_network(network())
    }

    fn for_network(network: &Network) -> Self {
        let empty = CacheEntry {
            values: network.feature_bias[..].try_into().expect("bias width"),
            pieces: [[Bitboard::EMPTY; 6]; 2],
        };
        Self {
            entries: vec![empty; 2 * BLOCKS * 64].into_boxed_slice(),
        }
    }

    fn slot(perspective: Color, block: usize, king: Square) -> usize {
        (perspective.index() * BLOCKS + block) * 64 + king.index()
    }
}

impl Default for RefreshCache {
    fn default() -> Self {
        Self::new()
    }
}

/// One move's feature changes for one perspective, whose king stands on the same
/// square before and after the move.
struct Changes {
    removed: [u32; 2],
    removed_len: usize,
    added: [u32; 2],
    added_len: usize,
    extra_gone: List<CHANGES>,
    extra_new: List<CHANGES>,
}

impl Changes {
    fn new() -> Self {
        Self {
            removed: [0; 2],
            removed_len: 0,
            added: [0; 2],
            added_len: 0,
            extra_gone: List::new(),
            extra_new: List::new(),
        }
    }

    /// Becomes the changes `dirty` records, with the piece-square features when `psq` is
    /// set. Refilling one value spares clearing new lists for every update.
    fn fill(
        &mut self,
        dirty: &Dirty,
        perspective: Color,
        (king, block): (Square, usize),
        psq: bool,
        weights: &[i8],
    ) {
        let changes = self;
        changes.removed_len = 0;
        changes.added_len = 0;
        changes.extra_gone.clear();
        changes.extra_new.clear();
        if psq {
            for &(piece, square) in dirty.removed() {
                changes.removed[changes.removed_len] =
                    feature(perspective, king, block, piece, square) as u32;
                changes.removed_len += 1;
            }
            for &(piece, square) in dirty.added() {
                changes.added[changes.added_len] =
                    feature(perspective, king, block, piece, square) as u32;
                changes.added_len += 1;
            }
        }
        let indexer = Indexer::new(perspective, king);
        let threats = dirty.threats();
        debug_assert!(threats.len() <= CHANGES);
        for &threat in threats {
            let feature = indexer.threat_index(threat);
            prefetch_row(weights, feature);
            let list = if threat & THREAT_ADDED == 0 {
                &mut changes.extra_gone
            } else {
                &mut changes.extra_new
            };
            list.push_below(feature, THREAT_INPUTS as u32);
        }
        let [before, after] = dirty.pawns();
        let changed = (before[0] ^ after[0]) | (before[1] ^ after[1]);
        if changed.0 != 0 {
            changed_pairs(before, changed, |pair| {
                changes.extra_gone.push(indexer.pair(pair))
            });
            changed_pairs(after, changed, |pair| {
                changes.extra_new.push(indexer.pair(pair))
            });
        }
    }

    fn gone(&self) -> &[u32] {
        &self.removed[..self.removed_len]
    }

    fn arrived(&self) -> &[u32] {
        &self.added[..self.added_len]
    }

    fn overflowed(&self) -> bool {
        self.extra_gone.overflowed || self.extra_new.overflowed
    }
}

/// The heavy pieces that decide each perspective's piece-square block.
#[derive(Clone, Copy)]
struct Heavy {
    queens: [i32; 2],
    rooks_and_queens: i32,
}

impl Heavy {
    fn of(position: &Position) -> Self {
        let queens = [Color::White, Color::Black]
            .map(|color| position.pieces(color, PieceType::Queen).count() as i32);
        let rooks = (position.pieces(Color::White, PieceType::Rook)
            | position.pieces(Color::Black, PieceType::Rook))
        .count() as i32;
        Self {
            queens,
            rooks_and_queens: rooks + queens[0] + queens[1],
        }
    }

    /// Stockfish's K32H3 block: 2 when the opponent has a queen, otherwise 1 when a rook
    /// or queen is on the board, otherwise 0.
    fn block(&self, perspective: Color) -> usize {
        if self.queens[perspective.other().index()] > 0 {
            2
        } else {
            usize::from(self.rooks_and_queens > 0)
        }
    }

    /// The heavy pieces before the move that `dirty` records.
    fn undo(&self, dirty: &Dirty) -> Self {
        let mut before = *self;
        let mut count = |piece: Piece, sign: i32| {
            if piece.kind == PieceType::Queen {
                before.queens[piece.color.index()] += sign;
            }
            if matches!(piece.kind, PieceType::Queen | PieceType::Rook) {
                before.rooks_and_queens += sign;
            }
        };
        for &(piece, _) in dirty.added() {
            count(piece, -1);
        }
        for &(piece, _) in dirty.removed() {
            count(piece, 1);
        }
        before
    }
}

/// The accumulators of the positions from the search's root to the current one, as
/// Stockfish 19's `AccumulatorStack` keeps them. Making a move only records what it
/// changed; a perspective's accumulator is brought up to date when a position is
/// evaluated, from the nearest one computed before it, or, past a move of its own king
/// or a change of its piece-square block, by a refresh of the current position from which
/// the earlier ones are then derived backwards. A null move leaves the stack alone, since the pieces stay where they are.
pub struct AccumulatorStack {
    network: Arc<Network>,
    entries: Box<[StackEntry]>,
    size: usize,
    cache: RefreshCache,
    changes: Changes,
}

struct StackEntry {
    accumulator: Accumulator,
    computed: [bool; 2],
    /// The move leading to this position.
    dirty: Dirty,
}

impl AccumulatorStack {
    pub fn new() -> Self {
        Self {
            network: shared_network(),
            entries: (0..STACK_DEPTH)
                .map(|_| StackEntry {
                    accumulator: Accumulator::default(),
                    computed: [false; 2],
                    dirty: Dirty::new(),
                })
                .collect(),
            size: 0,
            cache: RefreshCache::new(),
            changes: Changes::new(),
        }
    }

    /// A stack of no size, standing in for one handed back.
    pub fn empty() -> Self {
        Self {
            network: shared_network(),
            entries: Box::default(),
            size: 0,
            cache: RefreshCache {
                entries: Box::default(),
            },
            changes: Changes::new(),
        }
    }

    /// Changes the weights and discards their cached sums; call `reset` before searching.
    pub fn set_network(&mut self, network: Arc<Network>) {
        if !Arc::ptr_eq(&self.network, &network) {
            self.cache = RefreshCache::for_network(&network);
            self.network = network;
            self.size = 0;
        }
    }

    /// Starts over from `position`.
    pub fn reset(&mut self, position: &Position) {
        let root = &mut self.entries[0];
        for perspective in [Color::White, Color::Black] {
            let side = perspective.index();
            self.network.refresh_cached(
                position,
                perspective,
                &mut root.accumulator.values[side],
                &mut self.cache,
            );
        }
        root.computed = [true; 2];
        self.size = 1;
    }

    /// Adds the position after a move, whose changes the caller records in the result.
    pub fn push(&mut self) -> &mut Dirty {
        assert!(
            self.size < self.entries.len(),
            "accumulator stack exhausted"
        );
        let entry = &mut self.entries[self.size];
        entry.computed = [false; 2];
        self.size += 1;
        &mut entry.dirty
    }

    pub fn pop(&mut self) {
        debug_assert!(self.size > 1);
        self.size -= 1;
    }

    /// The current position's accumulator, brought up to date.
    pub fn current(&mut self, position: &Position) -> &Accumulator {
        self.update(position, Color::White);
        self.update(position, Color::Black);
        &self.entries[self.size - 1].accumulator
    }

    pub fn evaluate(&mut self, position: &Position) -> Output {
        self.current(position);
        self.network
            .evaluate(&self.entries[self.size - 1].accumulator, position)
    }

    fn update(&mut self, position: &Position, perspective: Color) {
        let side = perspective.index();
        let top = self.size - 1;
        if self.entries[top].computed[side] {
            return;
        }
        let refreshes = |dirty: &Dirty| {
            dirty.overflowed()
                || dirty
                    .king()
                    .is_some_and(|(color, _, _)| color == perspective)
        };
        // Walking back, the heavy pieces of each position come from the next one by
        // undoing its move, so that a move changing the block is found.
        let mut heavy = Heavy::of(position);
        let block = heavy.block(perspective);
        let mut last = top;
        let mut block_changed = false;
        while !self.entries[last].computed[side] {
            let dirty = &self.entries[last].dirty;
            let before = heavy.undo(dirty);
            block_changed = before.block(perspective) != heavy.block(perspective);
            if block_changed || refreshes(dirty) {
                break;
            }
            heavy = before;
            last -= 1;
        }
        let network = &self.network;
        let king = position.king(perspective);
        if self.entries[last].computed[side] {
            for next in last + 1..=top {
                Self::step(
                    &mut self.entries,
                    &mut self.changes,
                    network,
                    next - 1,
                    next,
                    perspective,
                    (king, block),
                );
            }
            return;
        }
        let (earlier, later) = self.entries.split_at_mut(top);
        let (parent, entry) = (&earlier[top - 1], &mut later[0]);
        let values = &mut entry.accumulator.values[side];
        let hybrid = last == top
            && !block_changed
            && parent.computed[side]
            && network.king_hybrid(
                &parent.accumulator.values[side],
                values,
                &entry.dirty,
                position,
                perspective,
                &mut self.cache,
                &mut self.changes,
            );
        if !hybrid {
            network.refresh_cached(position, perspective, values, &mut self.cache);
        }
        entry.computed[side] = true;
        for next in (last..top).rev() {
            Self::step(
                &mut self.entries,
                &mut self.changes,
                network,
                next + 1,
                next,
                perspective,
                (king, block),
            );
        }
    }

    /// Derives entry `to` from the adjacent entry `from` for one perspective.
    fn step(
        entries: &mut [StackEntry],
        changes: &mut Changes,
        network: &Network,
        from: usize,
        to: usize,
        perspective: Color,
        king: (Square, usize),
    ) {
        let side = perspective.index();
        let forward = to > from;
        let (parent, child) = if forward {
            let (earlier, later) = entries.split_at_mut(to);
            (&earlier[from], &mut later[0])
        } else {
            let (earlier, later) = entries.split_at_mut(from);
            (&later[0], &mut earlier[to])
        };
        let record = if forward { &child.dirty } else { &parent.dirty };
        changes.fill(record, perspective, king, true, &network.extra_weights);
        network.apply_changes(
            &parent.accumulator.values[side],
            &mut child.accumulator.values[side],
            changes,
            forward,
        );
        child.computed[side] = true;
    }
}

impl Default for AccumulatorStack {
    fn default() -> Self {
        Self::new()
    }
}

/// The bundled network, parsed on first use.
pub fn network() -> &'static Network {
    bundled_network()
}

/// Shared ownership of the bundled network, for searches that can select other weights.
pub fn shared_network() -> Arc<Network> {
    bundled_network().clone()
}

fn bundled_network() -> &'static Arc<Network> {
    static NETWORK: OnceLock<Arc<Network>> = OnceLock::new();
    NETWORK.get_or_init(|| Arc::new(Network::parse(NET).expect("bundled network is valid")))
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl Reader<'_> {
    fn take(&mut self, count: usize) -> Result<&[u8], &'static str> {
        if self.bytes.len() < count {
            return Err("network file is truncated");
        }
        let (head, tail) = self.bytes.split_at(count);
        self.bytes = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, &'static str> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("four bytes"),
        ))
    }

    fn i32s(&mut self, count: usize) -> Result<Box<[i32]>, &'static str> {
        Ok(self
            .take(count * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&quad| i32::from_le_bytes(quad))
            .collect())
    }

    fn i32_array<const N: usize>(&mut self) -> Result<[i32; N], &'static str> {
        Ok(self.i32s(N)?[..].try_into().expect("requested length"))
    }

    fn i8s(&mut self, count: usize) -> Result<Box<[i8]>, &'static str> {
        Ok(self.take(count)?.iter().map(|&byte| byte as i8).collect())
    }

    fn i16s(&mut self, count: usize) -> Result<Box<[i16]>, &'static str> {
        Ok(self
            .take(count * 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| i16::from_le_bytes(pair))
            .collect())
    }

    fn u16(&mut self) -> Result<u16, &'static str> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().expect("two bytes"),
        ))
    }
}

impl Network {
    /// Loads only the supported architecture, bounding the file before allocating weights.
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        use std::io::Read;
        const MAX_BYTES: u64 = ((EXTRA_INPUTS + PSQ_INPUTS) * HALF
            + 2 * HALF
            + RAW_STACKS * (FC0_OUTPUTS * HALF + FC1_OUTPUTS * FC1_INPUTS + 512)
            + 2 * RAW_STACKS
            + 8192) as u64;
        let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
        if file.metadata().map_err(|error| error.to_string())?.len() > MAX_BYTES {
            return Err("network file is too large for SFNNv20".to_owned());
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err("network file is too large for SFNNv20".to_owned());
        }
        Self::parse(&bytes).map_err(str::to_owned)
    }

    /// Reads the file format of the development build: a version, a hash and a
    /// description, the table mapping each layer-stack key to a stored stack, then the
    /// feature transformer and the stored layer stacks, each behind its own hash.
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let mut reader = Reader { bytes };
        if reader.u32()? != VERSION {
            return Err("unsupported network version");
        }
        if reader.u32()? != NETWORK_HASH {
            return Err("unsupported network architecture (expected SFNNv20)");
        }
        let description = reader.u32()? as usize;
        if description > 4096 {
            return Err("network description is too long");
        }
        reader.take(description)?;
        if reader.u32()? != STACK_TABLE_HASH || reader.u32()? != RAW_STACKS as u32 {
            return Err("unsupported network layer-stack table");
        }
        let stored = reader.u32()? as usize;
        if stored == 0 || stored > RAW_STACKS {
            return Err("network has an invalid number of layer stacks");
        }
        let mut fallback = [0_u16; RAW_STACKS];
        for slot in &mut fallback {
            *slot = reader.u16()?;
            if usize::from(*slot) >= RAW_STACKS {
                return Err("network layer-stack table is invalid");
            }
        }
        // Keys that fall back to themselves own a stored stack, in order; every other key
        // falls back to one of those.
        let mut stack_index = [0_u16; RAW_STACKS];
        let mut count = 0;
        for (key, &target) in fallback.iter().enumerate() {
            if usize::from(target) == key {
                stack_index[key] = count;
                count += 1;
            }
        }
        if usize::from(count) != stored {
            return Err("network layer-stack table is invalid");
        }
        for key in 0..RAW_STACKS {
            let target = usize::from(fallback[key]);
            if usize::from(fallback[target]) != target {
                return Err("network layer-stack table is invalid");
            }
            stack_index[key] = stack_index[target];
        }
        if reader.u32()? != TRANSFORMER_HASH {
            return Err("unsupported network feature transformer");
        }
        let feature_bias = reader.i16s(HALF)?;
        let threat_weights = reader.i8s(THREAT_INPUTS * HALF)?;
        let pair_weights = reader.i8s(PAIR_INPUTS * HALF)?;
        let feature_weights = reader.i8s(PSQ_INPUTS * HALF)?;
        let mut stacks = Vec::with_capacity(stored);
        for _ in 0..stored {
            if reader.u32()? != STACK_HASH {
                return Err("unsupported network layer stack");
            }
            let fc0_bias = reader.i32_array::<FC0_OUTPUTS>()?;
            let rows = reader.i8s(FC0_OUTPUTS * HALF)?;
            let fc0_weights = (0..FC0_OUTPUTS * HALF)
                .map(|index| {
                    let (group, rest) = (index / (4 * FC0_OUTPUTS), index % (4 * FC0_OUTPUTS));
                    rows[(rest / 4) * HALF + group * 4 + rest % 4]
                })
                .collect();
            let fc1_bias = reader.i32_array::<FC1_OUTPUTS>()?;
            let fc1_weights = reader.i8s(FC1_OUTPUTS * FC1_INPUTS)?;
            let [fc2_bias] = reader.i32_array::<1>()?;
            let fc2_weights = reader.i8s(FC2_INPUTS)?;
            stacks.push(Stack {
                fc0_bias,
                fc0_weights,
                fc1_bias,
                fc1_weights,
                fc2_bias,
                fc2_weights: fc2_weights[..].try_into().expect("128 weights"),
            });
        }
        if !reader.bytes.is_empty() {
            return Err("network file has trailing bytes");
        }
        let extra_weights = [threat_weights, pair_weights].concat().into_boxed_slice();
        debug_assert_eq!(extra_weights.len(), EXTRA_INPUTS * HALF);
        Ok(Self {
            feature_bias,
            feature_weights,
            extra_weights,
            stacks: stacks.into_boxed_slice(),
            stack_index,
        })
    }

    fn row(&self, feature: usize) -> &[i8; HALF] {
        self.feature_weights[feature * HALF..(feature + 1) * HALF]
            .try_into()
            .expect("row width")
    }

    /// Adds one piece-square feature in place.
    fn add_row(&self, values: &mut [i16; HALF], feature: usize) {
        for (value, &weight) in values.iter_mut().zip(self.row(feature)) {
            *value = value.wrapping_add(i16::from(weight));
        }
    }

    /// Adds every threat and pawn-pair feature of `position` for one perspective.
    fn add_extras(&self, position: &Position, perspective: Color, values: &mut [i16; HALF]) {
        let mut features = List::<{ 2 * MAX_EXTRA }>::new();
        Indexer::new(perspective, position.king(perspective)).features(
            all_threats(position).as_slice(),
            all_pairs(position).as_slice(),
            &mut features,
        );
        let parent = *values;
        update_values(values, &parent, self, &[], &[], &[], features.as_slice());
    }

    /// Recomputes one perspective's accumulator from the board.
    pub fn refresh(&self, position: &Position, perspective: Color, values: &mut [i16; HALF]) {
        values.copy_from_slice(&self.feature_bias);
        let king = position.king(perspective);
        let block = Heavy::of(position).block(perspective);
        for color in [Color::White, Color::Black] {
            for kind in PIECE_KINDS {
                for square in position.pieces(color, kind) {
                    let feature = feature(perspective, king, block, Piece { color, kind }, square);
                    self.add_row(values, feature);
                }
            }
        }
        self.add_extras(position, perspective, values);
    }

    /// Brings a cache entry for `king` to the pieces of `position`, removing and adding
    /// the pieces that differ in one pass over the sums.
    fn sync_entry(
        &self,
        entry: &mut CacheEntry,
        position: &Position,
        perspective: Color,
        (king, block): (Square, usize),
    ) {
        let mut removed = List::<32>::new();
        let mut added = List::<32>::new();
        for color in [Color::White, Color::Black] {
            for (index, kind) in PIECE_KINDS.into_iter().enumerate() {
                let now = position.pieces(color, kind);
                let before = entry.pieces[color.index()][index];
                let piece = Piece { color, kind };
                for square in before & !now {
                    removed.push(feature(perspective, king, block, piece, square) as u32);
                }
                for square in now & !before {
                    added.push(feature(perspective, king, block, piece, square) as u32);
                }
                entry.pieces[color.index()][index] = now;
            }
        }
        let parent = entry.values;
        update_values(
            &mut entry.values,
            &parent,
            self,
            removed.as_slice(),
            added.as_slice(),
            &[],
            &[],
        );
    }

    /// Refreshes one perspective through the cache entry for its king square.
    fn refresh_cached(
        &self,
        position: &Position,
        perspective: Color,
        values: &mut [i16; HALF],
        cache: &mut RefreshCache,
    ) {
        let king = position.king(perspective);
        let block = Heavy::of(position).block(perspective);
        let entry = &mut cache.entries[RefreshCache::slot(perspective, block, king)];
        self.sync_entry(entry, position, perspective, (king, block));
        *values = entry.values;
        self.add_extras(position, perspective, values);
    }

    /// Stockfish 19's hybrid update for a king move that stays on its half of the board,
    /// where the threat features keep their orientation: the cached piece-square sums for
    /// the new king square, plus the parent less the cached sums for the old square
    /// brought to the pieces before the move, which leaves the parent's threat features,
    /// plus the changed threats. Returns false where a full refresh is due instead.
    #[allow(clippy::too_many_arguments)]
    fn king_hybrid(
        &self,
        parent: &[i16; HALF],
        values: &mut [i16; HALF],
        dirty: &Dirty,
        after: &Position,
        perspective: Color,
        cache: &mut RefreshCache,
        changes: &mut Changes,
    ) -> bool {
        let new_king = after.king(perspective);
        let block = Heavy::of(after).block(perspective);
        let Some((_, old_king, _)) = dirty.king().filter(|&(color, _, _)| color == perspective)
        else {
            return false;
        };
        if dirty.is_castle()
            || dirty.overflowed()
            || (old_king.file() < 4) != (new_king.file() < 4)
            || after.occupied().count() < 15
        {
            return false;
        }
        // The pieces before the move, from the pieces after it.
        let mut previous = [[Bitboard::EMPTY; 6]; 2];
        for color in [Color::White, Color::Black] {
            for (index, kind) in PIECE_KINDS.into_iter().enumerate() {
                previous[color.index()][index] = after.pieces(color, kind);
            }
        }
        for &(piece, square) in dirty.added().iter().chain(dirty.removed()) {
            let board = &mut previous[piece.color.index()][piece.kind.index()];
            *board = *board ^ square.bit();
        }
        // Bring the new square's entry to the current pieces.
        let new_entry = &mut cache.entries[RefreshCache::slot(perspective, block, new_king)];
        self.sync_entry(new_entry, after, perspective, (new_king, block));
        let new_values = new_entry.values;
        // What the old square's entry lacks of, or has beyond, the previous pieces.
        let old_entry = &cache.entries[RefreshCache::slot(perspective, block, old_king)];
        let mut old_removed = List::<32>::new();
        let mut old_added = List::<32>::new();
        for color in [Color::White, Color::Black] {
            for (index, kind) in PIECE_KINDS.into_iter().enumerate() {
                let cached = old_entry.pieces[color.index()][index];
                let wanted = previous[color.index()][index];
                let piece = Piece { color, kind };
                for square in cached & !wanted {
                    old_removed.push(feature(perspective, old_king, block, piece, square) as u32);
                }
                for square in wanted & !cached {
                    old_added.push(feature(perspective, old_king, block, piece, square) as u32);
                }
            }
        }
        if old_removed.overflowed || old_added.overflowed {
            return false;
        }
        let mut base = [0_i16; HALF];
        for (index, slot) in base.iter_mut().enumerate() {
            *slot = parent[index]
                .wrapping_add(new_values[index])
                .wrapping_sub(old_entry.values[index]);
        }
        changes.fill(
            dirty,
            perspective,
            (new_king, block),
            false,
            &self.extra_weights,
        );
        if changes.overflowed() {
            return false;
        }
        let (extra_gone, extra_new) = (&changes.extra_gone, &changes.extra_new);
        update_values(
            values,
            &base,
            self,
            old_added.as_slice(),
            old_removed.as_slice(),
            extra_gone.as_slice(),
            extra_new.as_slice(),
        );
        true
    }

    /// One perspective's accumulator from another's by the feature changes between
    /// them: forward, the changes of the move leading to it, or backward, undoing them.
    fn apply_changes(
        &self,
        parent: &[i16; HALF],
        values: &mut [i16; HALF],
        changes: &Changes,
        forward: bool,
    ) {
        let (gone, new) = (changes.gone(), changes.arrived());
        let (extra_gone, extra_new) = (changes.extra_gone.as_slice(), changes.extra_new.as_slice());
        let (gone, new, extra_gone, extra_new) = if forward {
            (gone, new, extra_gone, extra_new)
        } else {
            (new, gone, extra_new, extra_gone)
        };
        update_values(values, parent, self, gone, new, extra_gone, extra_new);
    }

    pub fn fresh(&self, position: &Position) -> Accumulator {
        let mut accumulator = Accumulator::default();
        for perspective in [Color::White, Color::Black] {
            let side = perspective.index();
            self.refresh(position, perspective, &mut accumulator.values[side]);
        }
        accumulator
    }

    /// Network output for the side to move of `position`, whose accumulator is given.
    pub fn evaluate(&self, accumulator: &Accumulator, position: &Position) -> Output {
        let side = position.side_to_move();
        let (us, them) = (side.index(), side.other().index());
        // Each perspective's two halves are clipped to 0 to 255 and multiplied pairwise.
        let mut input = [0_u8; HALF];
        for (half, perspective) in [us, them].into_iter().enumerate() {
            let (low, high) = accumulator.values[perspective].split_at(HALF / 2);
            pairwise(
                low.try_into().expect("half width"),
                high.try_into().expect("half width"),
                (&mut input[half * HALF / 2..(half + 1) * HALF / 2])
                    .try_into()
                    .expect("half width"),
            );
        }
        let stack = &self.stacks[usize::from(self.stack_index[layer_stack(position)])];
        let fc0 = first_layer(&input, &stack.fc0_weights);
        let fc0: [i32; FC0_OUTPUTS] = std::array::from_fn(|row| stack.fc0_bias[row] + fc0[row]);
        // Every layer's outputs go on both squared and clipped, and the last layer reads
        // all of them.
        let mut hidden = [0_u8; FC2_INPUTS];
        activate(&fc0, &mut hidden[..FC1_INPUTS], WEIGHT_SCALE_BITS + 1);
        let fc1 = products::<FC1_OUTPUTS>(&hidden[..FC1_INPUTS], &stack.fc1_weights);
        let fc1: [i32; FC1_OUTPUTS] = std::array::from_fn(|row| stack.fc1_bias[row] + fc1[row]);
        activate(&fc1, &mut hidden[FC1_INPUTS..], WEIGHT_SCALE_BITS);
        let fc2 = stack.fc2_bias
            + hidden
                .iter()
                .zip(&stack.fc2_weights)
                .map(|(&input, &weight)| i32::from(input) * i32::from(weight))
                .sum::<i32>();
        let forward = fc2 + fc0[FC0_OUTPUTS - 2] - fc0[FC0_OUTPUTS - 1];
        // 1.0 in the output is 128 << 6 twice over, and becomes 600.
        let positional = i64::from(forward) * 600 / (128 * (1 << WEIGHT_SCALE_BITS) * 2);
        Output {
            positional: positional as i32,
        }
    }

    /// Evaluates a position from scratch.
    pub fn evaluate_position(&self, position: &Position) -> Output {
        self.evaluate(&self.fresh(position), position)
    }
}

/// Writes the squared activations of `values` into the first half of `out` and the
/// clipped ones into the second, both on the scale of `shift` bits.
fn activate(values: &[i32], out: &mut [u8], shift: u32) {
    let (squared, clipped) = out.split_at_mut(values.len());
    for ((&value, squared), clipped) in values.iter().zip(squared).zip(clipped) {
        let value64 = i64::from(value);
        *squared = ((value64 * value64) >> (2 * shift + 7)).min(127) as u8;
        *clipped = (value >> shift).clamp(0, 127) as u8;
    }
}

/// Writes `parent` less the `sub` features plus the `add` features into `values` in one
/// pass, piece-square rows of 16 bits and threat or pawn-pair rows of 8, a tile at a time
/// so the running sums stay in registers. On x86-64 the same loop is compiled a second
/// time for AVX2 and chosen at run time, since the release builds target the baseline
/// instruction set.
fn update_values(
    values: &mut [i16; HALF],
    parent: &[i16; HALF],
    network: &Network,
    sub: &[u32],
    add: &[u32],
    sub_extra: &[u32],
    add_extra: &[u32],
) {
    let rows = Rows {
        weights: &network.feature_weights,
        extra: &network.extra_weights,
        sub,
        add,
        sub_extra,
        add_extra,
    };
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 was just detected.
            return unsafe { simd::update_avx2(values, parent, &rows) };
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: Neon is part of the aarch64 baseline.
        return unsafe { simd::update_neon(values, parent, &rows) };
    }
    #[allow(unreachable_code)]
    update_plain::<128>(values, parent, &rows);
}

/// The weight tables and the features an update removes and adds.
struct Rows<'a> {
    weights: &'a [i8],
    extra: &'a [i8],
    sub: &'a [u32],
    add: &'a [u32],
    sub_extra: &'a [u32],
    add_extra: &'a [u32],
}

impl Rows<'_> {
    fn row(&self, feature: u32, start: usize, len: usize) -> &[i8] {
        &self.weights[feature as usize * HALF + start..][..len]
    }

    fn extra_row(&self, feature: u32, start: usize, len: usize) -> &[i8] {
        &self.extra[feature as usize * HALF + start..][..len]
    }
}

#[inline(always)]
fn update_plain<const TILE: usize>(values: &mut [i16; HALF], parent: &[i16; HALF], rows: &Rows) {
    for start in (0..HALF).step_by(TILE) {
        let range = start..start + TILE;
        let mut tile: [i16; TILE] = parent[range.clone()].try_into().expect("tile width");
        for &feature in rows.sub {
            for (value, &weight) in tile.iter_mut().zip(rows.row(feature, start, TILE)) {
                *value = value.wrapping_sub(i16::from(weight));
            }
        }
        for &feature in rows.add {
            for (value, &weight) in tile.iter_mut().zip(rows.row(feature, start, TILE)) {
                *value = value.wrapping_add(i16::from(weight));
            }
        }
        for &feature in rows.sub_extra {
            for (value, &weight) in tile.iter_mut().zip(rows.extra_row(feature, start, TILE)) {
                *value = value.wrapping_sub(i16::from(weight));
            }
        }
        for &feature in rows.add_extra {
            for (value, &weight) in tile.iter_mut().zip(rows.extra_row(feature, start, TILE)) {
                *value = value.wrapping_add(i16::from(weight));
            }
        }
        values[range].copy_from_slice(&tile);
    }
}

/// Clips both halves to 0 to 255 and writes their products scaled down by 512, which
/// stay below 128.
fn pairwise(low: &[i16; HALF / 2], high: &[i16; HALF / 2], out: &mut [u8; HALF / 2]) {
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: Neon is part of the aarch64 baseline.
        unsafe { simd::pairwise_neon(low, high, out) }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: AVX2 was just detected.
            return unsafe { simd::pairwise_avx2(low, high, out) };
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    pairwise_scalar(low, high, out);
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn pairwise_scalar(low: &[i16; HALF / 2], high: &[i16; HALF / 2], out: &mut [u8; HALF / 2]) {
    for ((slot, &low), &high) in out.iter_mut().zip(low).zip(high) {
        // Both factors are at most 255, so their product fits in 16 bits.
        let (low, high) = (low.clamp(0, 255) as u16, high.clamp(0, 255) as u16);
        *slot = ((low * high) >> 9) as u8;
    }
}

/// Room for the groups of four inputs that are not all zero, with slack for the four
/// indices the vector version writes at once.
const GROUP_SLOTS: usize = HALF / 4 + 4;

/// Groups of four inputs that are not all zero, listed without branching since about half
/// of them are zero and a branch on each would mostly mispredict.
fn nonzero_groups(input: &[u8; HALF], groups: &mut [u16; GROUP_SLOTS]) -> usize {
    let mut count = 0;
    for (group, chunk) in input.as_chunks::<4>().0.iter().enumerate() {
        groups[count] = group as u16;
        count += usize::from(u32::from_ne_bytes(*chunk) != 0);
    }
    count
}

/// The first layer's sums for inputs of 0 to 127, visiting only the groups of four
/// inputs that are not all zero, which after the pairwise products are about half.
fn first_layer(input: &[u8; HALF], weights: &[i8]) -> [i32; FC0_OUTPUTS] {
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("dotprod") {
            // SAFETY: the dot-product extension was just detected.
            return unsafe { simd::first_layer_neon(input, weights) };
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        match simd::x86_level() {
            // SAFETY: each level is chosen only when its features were detected.
            simd::X86Level::AvxVnni => return unsafe { simd::first_layer_avxvnni(input, weights) },
            simd::X86Level::Avx512Vnni => {
                return unsafe { simd::first_layer_avx512vnni(input, weights) }
            }
            simd::X86Level::Avx2 => return unsafe { simd::first_layer_avx2(input, weights) },
            simd::X86Level::Baseline => {}
        }
    }
    first_layer_scalar(input, weights)
}

fn first_layer_scalar(input: &[u8; HALF], weights: &[i8]) -> [i32; FC0_OUTPUTS] {
    let mut out = [0; FC0_OUTPUTS];
    let mut groups = [0; GROUP_SLOTS];
    let count = nonzero_groups(input, &mut groups);
    for &group in &groups[..count] {
        let group = usize::from(group);
        let chunk = &input.as_chunks::<4>().0[group];
        let rows = &weights[group * 4 * FC0_OUTPUTS..(group + 1) * 4 * FC0_OUTPUTS];
        for (out, row) in out.iter_mut().zip(rows.as_chunks::<4>().0) {
            *out += chunk
                .iter()
                .zip(row)
                .map(|(&input, &weight)| i32::from(input) * i32::from(weight))
                .sum::<i32>();
        }
    }
    out
}

/// Dot products of clipped activations (0 to 127) with each of the `ROWS` rows of
/// signed weights stored one after another. Input lengths are multiples of 32 and row
/// counts multiples of 4, which every layer of this network has.
fn products<const ROWS: usize>(input: &[u8], weights: &[i8]) -> [i32; ROWS] {
    debug_assert!(
        weights.len() == ROWS * input.len()
            && input.len().is_multiple_of(32)
            && ROWS.is_multiple_of(4)
    );
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("dotprod") {
            // SAFETY: the dot-product extension was just detected and the lengths match.
            return unsafe { simd::products_neon(input, weights) };
        }
        products_scalar(input, weights)
    }
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: each level is chosen only when its features were detected, and the
        // lengths match.
        match simd::x86_level() {
            simd::X86Level::AvxVnni => unsafe { simd::products_avxvnni(input, weights) },
            simd::X86Level::Avx512Vnni => unsafe { simd::products_avx512vnni(input, weights) },
            simd::X86Level::Avx2 => unsafe { simd::products_avx2(input, weights) },
            simd::X86Level::Baseline => products_scalar(input, weights),
        }
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        products_scalar(input, weights)
    }
}

fn products_scalar<const ROWS: usize>(input: &[u8], weights: &[i8]) -> [i32; ROWS] {
    std::array::from_fn(|row| {
        input
            .iter()
            .zip(&weights[row * input.len()..(row + 1) * input.len()])
            .map(|(&input, &weight)| i32::from(input) * i32::from(weight))
            .sum()
    })
}

mod simd {
    use super::{Rows, FC0_OUTPUTS, HALF};

    #[cfg(target_arch = "aarch64")]
    pub unsafe fn pairwise_neon(
        low: &[i16; HALF / 2],
        high: &[i16; HALF / 2],
        out: &mut [u8; HALF / 2],
    ) {
        use std::arch::aarch64::*;
        let zero = vdupq_n_s16(0);
        let ceiling = vdupq_n_s16(255);
        let clip =
            |values: int16x8_t| vreinterpretq_u16_s16(vminq_s16(vmaxq_s16(values, zero), ceiling));
        for start in (0..HALF / 2).step_by(16) {
            let mut bytes = [vdup_n_u8(0); 2];
            for (index, half) in bytes.iter_mut().enumerate() {
                let offset = start + index * 8;
                let product = vmulq_u16(
                    clip(vld1q_s16(low.as_ptr().add(offset))),
                    clip(vld1q_s16(high.as_ptr().add(offset))),
                );
                *half = vmovn_u16(vshrq_n_u16::<9>(product));
            }
            vst1q_u8(out.as_mut_ptr().add(start), vcombine_u8(bytes[0], bytes[1]));
        }
    }

    /// A bit for each group of four inputs that are not all zero, in order. Sixteen
    /// groups at a time go into one mask with a single horizontal sum, and no step waits
    /// on another, as in Stockfish's nonzero bitset.
    #[cfg(target_arch = "aarch64")]
    pub unsafe fn nonzero_mask_neon(input: &[u8; HALF]) -> [u64; HALF / 256] {
        use std::arch::aarch64::*;
        let weights = [
            vld1q_u32([1, 2, 4, 8].as_ptr()),
            vld1q_u32([16, 32, 64, 128].as_ptr()),
            vld1q_u32([256, 512, 1024, 2048].as_ptr()),
            vld1q_u32([4096, 8192, 16_384, 32_768].as_ptr()),
        ];
        let mut masks = [0_u16; HALF / 64];
        for (step, mask) in masks.iter_mut().enumerate() {
            let words = input.as_ptr().add(step * 64).cast::<u32>();
            let bits: [uint32x4_t; 4] = std::array::from_fn(|index| {
                let lanes = vld1q_u32(words.add(index * 4));
                vandq_u32(vtstq_u32(lanes, lanes), weights[index])
            });
            let bits = vorrq_u32(vorrq_u32(bits[0], bits[1]), vorrq_u32(bits[2], bits[3]));
            *mask = vaddvq_u32(bits) as u16;
        }
        std::array::from_fn(|index| {
            (0..4).fold(0, |word, part| {
                word | (u64::from(masks[index * 4 + part]) << (16 * part))
            })
        })
    }

    #[cfg(target_arch = "aarch64")]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn first_layer_neon(input: &[u8; HALF], weights: &[i8]) -> [i32; FC0_OUTPUTS] {
        use std::arch::aarch64::*;
        let mut sums = [vdupq_n_s32(0); FC0_OUTPUTS / 4];
        let chunks = input.as_chunks::<4>().0;
        for (index, &word) in nonzero_mask_neon(input).iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let group = index * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let word = u32::from_ne_bytes(chunks[group]);
                // Activations never exceed 127, so they are also valid signed bytes.
                let input = vreinterpretq_s8_u32(vdupq_n_u32(word));
                let rows = weights[group * 4 * FC0_OUTPUTS..].as_ptr();
                for (index, sum) in sums.iter_mut().enumerate() {
                    *sum = vdotq_s32(*sum, input, vld1q_s8(rows.add(index * 16)));
                }
            }
        }
        let mut out = [0; FC0_OUTPUTS];
        for (out, sum) in out.as_chunks_mut::<4>().0.iter_mut().zip(sums) {
            vst1q_s32(out.as_mut_ptr(), sum);
        }
        out
    }

    /// Sixteen registers of eight lanes hold a 128-lane tile while every row is applied;
    /// the byte rows are widened as they are added.
    #[cfg(target_arch = "aarch64")]
    pub unsafe fn update_neon(values: &mut [i16; HALF], parent: &[i16; HALF], rows: &Rows) {
        use std::arch::aarch64::*;
        const LANES: usize = 128;
        for start in (0..HALF).step_by(LANES) {
            let mut tile: [int16x8_t; LANES / 8] =
                std::array::from_fn(|index| vld1q_s16(parent.as_ptr().add(start + index * 8)));
            let sub = rows
                .sub
                .iter()
                .map(|&feature| rows.row(feature, start, LANES));
            let sub_extra = rows
                .sub_extra
                .iter()
                .map(|&feature| rows.extra_row(feature, start, LANES));
            for row in sub.chain(sub_extra) {
                let row = row.as_ptr();
                for (index, pair) in tile.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let bytes = vld1q_s8(row.add(index * 16));
                    pair[0] = vsubw_s8(pair[0], vget_low_s8(bytes));
                    pair[1] = vsubw_high_s8(pair[1], bytes);
                }
            }
            let add = rows
                .add
                .iter()
                .map(|&feature| rows.row(feature, start, LANES));
            let add_extra = rows
                .add_extra
                .iter()
                .map(|&feature| rows.extra_row(feature, start, LANES));
            for row in add.chain(add_extra) {
                let row = row.as_ptr();
                for (index, pair) in tile.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let bytes = vld1q_s8(row.add(index * 16));
                    pair[0] = vaddw_s8(pair[0], vget_low_s8(bytes));
                    pair[1] = vaddw_high_s8(pair[1], bytes);
                }
            }
            for (index, lanes) in tile.into_iter().enumerate() {
                vst1q_s16(values.as_mut_ptr().add(start + index * 8), lanes);
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    pub unsafe fn update_avx2(values: &mut [i16; HALF], parent: &[i16; HALF], rows: &Rows) {
        super::update_plain::<128>(values, parent, rows);
    }

    /// Rows go four at a time so that each input load serves four independent sums.
    #[cfg(target_arch = "aarch64")]
    #[target_feature(enable = "dotprod")]
    pub unsafe fn products_neon<const ROWS: usize>(input: &[u8], weights: &[i8]) -> [i32; ROWS] {
        use std::arch::aarch64::*;
        let mut out = [0; ROWS];
        let chunks = input.as_chunks::<16>().0;
        for (group, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let rows: [&[i8]; 4] = std::array::from_fn(|index| {
                let row = group * 4 + index;
                &weights[row * input.len()..(row + 1) * input.len()]
            });
            let mut sums = [vdupq_n_s32(0); 4];
            for (index, chunk) in chunks.iter().enumerate() {
                // Activations never exceed 127, so they are also valid signed bytes.
                let input = vreinterpretq_s8_u8(vld1q_u8(chunk.as_ptr()));
                for (sum, row) in sums.iter_mut().zip(rows) {
                    *sum = vdotq_s32(*sum, input, vld1q_s8(row[index * 16..].as_ptr()));
                }
            }
            for (out, sum) in out.iter_mut().zip(sums) {
                *out = vaddvq_s32(sum);
            }
        }
        out
    }

    /// The widest x86-64 instruction set the network layers can use on this machine.
    #[cfg(target_arch = "x86_64")]
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum X86Level {
        Baseline,
        Avx2,
        AvxVnni,
        Avx512Vnni,
    }

    #[cfg(target_arch = "x86_64")]
    pub fn x86_level() -> X86Level {
        use std::sync::atomic::{AtomicU8, Ordering};
        static LEVEL: AtomicU8 = AtomicU8::new(u8::MAX);
        let levels = [
            X86Level::Baseline,
            X86Level::Avx2,
            X86Level::AvxVnni,
            X86Level::Avx512Vnni,
        ];
        let cached = LEVEL.load(Ordering::Relaxed);
        if let Some(&level) = levels.get(usize::from(cached)) {
            return level;
        }
        let level = if !std::is_x86_feature_detected!("avx2") {
            X86Level::Baseline
        } else if std::is_x86_feature_detected!("avxvnni") {
            X86Level::AvxVnni
        } else if std::is_x86_feature_detected!("avx512vnni")
            && std::is_x86_feature_detected!("avx512vl")
        {
            X86Level::Avx512Vnni
        } else {
            X86Level::Avx2
        };
        LEVEL.store(level as u8, Ordering::Relaxed);
        level
    }

    /// Adds to each 32-bit lane of `sum` the four products of the unsigned input bytes and
    /// the signed weight bytes in that lane. Inputs never exceed 127 and each pair sum
    /// stays within 2 * 127 * 128, so the saturating multiply-add is exact.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn dot_avx2(
        sum: std::arch::x86_64::__m256i,
        input: std::arch::x86_64::__m256i,
        weights: std::arch::x86_64::__m256i,
    ) -> std::arch::x86_64::__m256i {
        use std::arch::x86_64::*;
        let pairs = _mm256_maddubs_epi16(input, weights);
        _mm256_add_epi32(sum, _mm256_madd_epi16(pairs, _mm256_set1_epi16(1)))
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,avxvnni")]
    #[inline]
    unsafe fn dot_avxvnni(
        sum: std::arch::x86_64::__m256i,
        input: std::arch::x86_64::__m256i,
        weights: std::arch::x86_64::__m256i,
    ) -> std::arch::x86_64::__m256i {
        std::arch::x86_64::_mm256_dpbusd_avx_epi32(sum, input, weights)
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2,avx512vnni,avx512vl")]
    #[inline]
    unsafe fn dot_avx512vnni(
        sum: std::arch::x86_64::__m256i,
        input: std::arch::x86_64::__m256i,
        weights: std::arch::x86_64::__m256i,
    ) -> std::arch::x86_64::__m256i {
        std::arch::x86_64::_mm256_dpbusd_epi32(sum, input, weights)
    }

    /// A bit for each group of four inputs that are not all zero, eight groups to a
    /// compare.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn nonzero_mask_avx2(input: &[u8; HALF]) -> [u64; HALF / 256] {
        use std::arch::x86_64::*;
        let zero = _mm256_setzero_si256();
        std::array::from_fn(|word| {
            (0..8).fold(0, |mask, step| {
                let lanes = _mm256_loadu_si256(input.as_ptr().add(word * 256 + step * 32).cast());
                let zeros =
                    _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_cmpeq_epi32(lanes, zero)));
                mask | (u64::from(!zeros as u8) << (step * 8))
            })
        })
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    pub unsafe fn pairwise_avx2(
        low: &[i16; HALF / 2],
        high: &[i16; HALF / 2],
        out: &mut [u8; HALF / 2],
    ) {
        use std::arch::x86_64::*;
        let zero = _mm256_setzero_si256();
        let ceiling = _mm256_set1_epi16(255);
        let load = |values: &[i16; HALF / 2], offset: usize| {
            let lanes = _mm256_loadu_si256(values.as_ptr().add(offset).cast());
            _mm256_min_epi16(_mm256_max_epi16(lanes, zero), ceiling)
        };
        for start in (0..HALF / 2).step_by(32) {
            // Both factors are at most 255, so the low 16 bits hold the whole product.
            let products: [__m256i; 2] = std::array::from_fn(|half| {
                let offset = start + half * 16;
                _mm256_srli_epi16::<9>(_mm256_mullo_epi16(load(low, offset), load(high, offset)))
            });
            let packed = _mm256_packus_epi16(products[0], products[1]);
            let ordered = _mm256_permute4x64_epi64::<0b11_01_10_00>(packed);
            _mm256_storeu_si256(out.as_mut_ptr().add(start).cast(), ordered);
        }
    }

    /// The sparse first layer and the dense products, compiled once per instruction set
    /// with the matching four-byte dot product.
    #[cfg(target_arch = "x86_64")]
    macro_rules! x86_layers {
        ($first:ident, $products:ident, $features:literal, $dot:ident) => {
            #[target_feature(enable = $features)]
            pub unsafe fn $first(input: &[u8; HALF], weights: &[i8]) -> [i32; FC0_OUTPUTS] {
                use std::arch::x86_64::*;
                let mut sums = [_mm256_setzero_si256(); FC0_OUTPUTS / 8];
                let chunks = input.as_chunks::<4>().0;
                for (index, &word) in nonzero_mask_avx2(input).iter().enumerate() {
                    let mut bits = word;
                    while bits != 0 {
                        let group = index * 64 + bits.trailing_zeros() as usize;
                        bits &= bits - 1;
                        let input = _mm256_set1_epi32(u32::from_ne_bytes(chunks[group]) as i32);
                        let rows = weights[group * 4 * FC0_OUTPUTS..].as_ptr();
                        for (index, sum) in sums.iter_mut().enumerate() {
                            let weights = _mm256_loadu_si256(rows.add(index * 32).cast());
                            *sum = $dot(*sum, input, weights);
                        }
                    }
                }
                let mut out = [0; FC0_OUTPUTS];
                for (out, sum) in out.as_chunks_mut::<8>().0.iter_mut().zip(sums) {
                    _mm256_storeu_si256(out.as_mut_ptr().cast(), sum);
                }
                out
            }

            /// Rows go four at a time so that each input load serves four sums.
            #[target_feature(enable = $features)]
            pub unsafe fn $products<const ROWS: usize>(
                input: &[u8],
                weights: &[i8],
            ) -> [i32; ROWS] {
                use std::arch::x86_64::*;
                let mut out = [0; ROWS];
                let chunks = input.as_chunks::<32>().0;
                for (group, out) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let rows: [&[i8]; 4] = std::array::from_fn(|index| {
                        let row = group * 4 + index;
                        &weights[row * input.len()..(row + 1) * input.len()]
                    });
                    let mut sums = [_mm256_setzero_si256(); 4];
                    for (index, chunk) in chunks.iter().enumerate() {
                        let input = _mm256_loadu_si256(chunk.as_ptr().cast());
                        for (sum, row) in sums.iter_mut().zip(rows) {
                            let weights = _mm256_loadu_si256(row[index * 32..].as_ptr().cast());
                            *sum = $dot(*sum, input, weights);
                        }
                    }
                    // Sums of rows 0 and 1, then 2 and 3, interleaved by pairs of lanes;
                    // one more round leaves each row's total split across the two halves.
                    let low = _mm256_hadd_epi32(sums[0], sums[1]);
                    let high = _mm256_hadd_epi32(sums[2], sums[3]);
                    let quads = _mm256_hadd_epi32(low, high);
                    let totals = _mm_add_epi32(
                        _mm256_castsi256_si128(quads),
                        _mm256_extracti128_si256::<1>(quads),
                    );
                    _mm_storeu_si128(out.as_mut_ptr().cast(), totals);
                }
                out
            }
        };
    }

    #[cfg(target_arch = "x86_64")]
    x86_layers!(first_layer_avx2, products_avx2, "avx2", dot_avx2);
    #[cfg(target_arch = "x86_64")]
    x86_layers!(
        first_layer_avxvnni,
        products_avxvnni,
        "avx2,avxvnni",
        dot_avxvnni
    );
    #[cfg(target_arch = "x86_64")]
    x86_layers!(
        first_layer_avx512vnni,
        products_avx512vnni,
        "avx2,avx512vnni,avx512vl",
        dot_avx512vnni
    );
}

/// HalfKAv2_hm feature index. The perspective's king chooses one of 32 buckets by its
/// rank and its distance from the nearer edge file; the board is mirrored so that the
/// king stands on files e to h and rotated for Black. Pieces count as the perspective's
/// own or the enemy's, and both kings share one kind.
pub fn feature(
    perspective: Color,
    king: Square,
    block: usize,
    piece: Piece,
    square: Square,
) -> usize {
    let (file, rank) = (king.index() % 8, king.index() / 8);
    let (rank_flip, relative_rank) = if perspective == Color::White {
        (0, rank)
    } else {
        (56, 7 - rank)
    };
    let (file_flip, edge_distance) = if file < 4 { (7, file) } else { (0, 7 - file) };
    let bucket = (7 - relative_rank) * 4 + edge_distance;
    let kind = if piece.kind == PieceType::King {
        640
    } else {
        piece.kind.index() * 128 + 64 * usize::from(piece.color != perspective)
    };
    block * PSQ_BLOCK + (square.index() ^ rank_flip ^ file_flip) + kind + PIECE_SQUARES * bucket
}

/// The development build's layer-stack key: the piece-count band, which sides have a
/// queen, whether pawns stand on both halves of the board, one or none, and whether
/// either side has two pieces other than pawns and the king.
fn layer_stack(position: &Position) -> usize {
    const QUEEN_SIDE: u64 = 0x0F0F_0F0F_0F0F_0F0F;
    let us = position.side_to_move();
    let band = (position.occupied().count() as usize - 1) / 4;
    let has_queen = |color| position.pieces(color, PieceType::Queen) != Bitboard::EMPTY;
    let queens = 2 * usize::from(has_queen(us)) + usize::from(has_queen(us.other()));
    let pawns = (position.pieces(Color::White, PieceType::Pawn)
        | position.pieces(Color::Black, PieceType::Pawn))
    .0;
    let layout = if pawns == 0 {
        2
    } else if pawns & QUEEN_SIDE != 0 && pawns & !QUEEN_SIDE != 0 {
        0
    } else {
        1
    };
    let officers = |color| {
        [
            PieceType::Knight,
            PieceType::Bishop,
            PieceType::Rook,
            PieceType::Queen,
        ]
        .iter()
        .map(|&kind| position.pieces(color, kind).count())
        .sum::<u32>()
    };
    let many = officers(Color::White).max(officers(Color::Black)) >= 2;
    ((band * 4 + queens) * 3 + layout) * 2 + usize::from(many)
}

#[cfg(test)]
mod tests {

    use inphzugzwang_core::{Dirty, THREAT_ADDED};

    /// The threats a move changes, from comparing the positions around the squares it
    /// empties or fills, as (gone, new).
    fn compared(before: &Position, after: &Position, dirty: &Dirty) -> (Vec<u32>, Vec<u32>) {
        let mut changed = Bitboard::EMPTY;
        for &(_, square) in dirty.removed().iter().chain(dirty.added()) {
            changed = changed | square.bit();
        }
        let (gone, new) = difference(
            touching_threats(before, changed).as_slice(),
            touching_threats(after, changed).as_slice(),
        );
        (gone.as_slice().to_vec(), new.as_slice().to_vec())
    }

    /// The net threat changes a record lists: each threat's appearances less its
    /// disappearances, as (gone, new).
    fn recorded(dirty: &Dirty) -> (Vec<u32>, Vec<u32>) {
        let mut net = std::collections::BTreeMap::<u32, i32>::new();
        for &threat in dirty.threats() {
            *net.entry(threat & !THREAT_ADDED).or_default() +=
                if threat & THREAT_ADDED == 0 { -1 } else { 1 };
        }
        let gone = net
            .iter()
            .filter(|&(_, &n)| n < 0)
            .map(|(&t, _)| t)
            .collect();
        let new = net
            .iter()
            .filter(|&(_, &n)| n > 0)
            .map(|(&t, _)| t)
            .collect();
        assert!(net.values().all(|n| n.abs() <= 1));
        (gone, new)
    }

    #[test]
    fn recorded_threats_match_the_positions() {
        let suites = [
            include_str!("../../../tests/perft/standard.txt"),
            include_str!("../../../tests/perft/chess960.txt"),
        ];
        let mut dirty = Dirty::new();
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut checked = 0;
        for fen in suites
            .iter()
            .flat_map(|suite| suite.lines())
            .filter_map(|line| line.splitn(4, '|').nth(3))
        {
            let mut position = Position::from_fen(fen).unwrap();
            for _ in 0..40 {
                let moves = position.legal_moves();
                if moves.is_empty() {
                    break;
                }
                for mv in moves.iter() {
                    let before = position.clone();
                    position.make_recorded(mv, &mut dirty);
                    if !dirty.overflowed() {
                        assert_eq!(
                            recorded(&dirty),
                            compared(&before, &position, &dirty),
                            "{} {}",
                            before.fen(),
                            before.format_move(mv, true)
                        );
                        checked += 1;
                    }
                    position.unmake();
                }
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                position.make(moves.get(seed as usize % moves.len()));
            }
        }
        assert!(checked > 10_000, "{checked}");
    }
    use super::*;

    #[test]
    fn changing_network_discards_cached_sums() {
        let mut external = Network::parse(NET).unwrap();
        external.feature_bias[0] = external.feature_bias[0].wrapping_add(100);
        let external = Arc::new(external);
        let mut stack = AccumulatorStack::new();
        let position = Position::startpos();
        stack.reset(&position);
        let before = stack.current(&position).clone();
        stack.set_network(external.clone());
        stack.reset(&position);
        assert!(stack.current(&position).values == external.fresh(&position).values);
        assert!(stack.current(&position).values != before.values);
        stack.set_network(shared_network());
        stack.reset(&position);
        assert!(stack.current(&position).values == before.values);
    }

    #[test]
    fn sparse_first_layer_matches_dense() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..50 {
            // Mostly zero inputs, as after the pairwise products.
            let input: [u8; HALF] = std::array::from_fn(|_| {
                if next() % 3 == 0 {
                    (next() % 128) as u8
                } else {
                    0
                }
            });
            let rows: Vec<i8> = (0..FC0_OUTPUTS * HALF).map(|_| next() as i8).collect();
            let grouped: Vec<i8> = (0..FC0_OUTPUTS * HALF)
                .map(|index| {
                    let (group, rest) = (index / (4 * FC0_OUTPUTS), index % (4 * FC0_OUTPUTS));
                    rows[(rest / 4) * HALF + group * 4 + rest % 4]
                })
                .collect();
            let dense = products_scalar::<FC0_OUTPUTS>(&input, &rows);
            assert_eq!(first_layer(&input, &grouped), dense);
            assert_eq!(first_layer_scalar(&input, &grouped), dense);
        }
    }

    #[test]
    fn vector_products_match_scalar() {
        let mut state = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for length in [32, 1024] {
            for _ in 0..50 {
                let input: Vec<u8> = (0..length).map(|_| (next() % 128) as u8).collect();
                let weights: Vec<i8> = (0..length * 32).map(|_| next() as i8).collect();
                assert_eq!(
                    products::<32>(&input, &weights),
                    products_scalar::<32>(&input, &weights)
                );
            }
            let input = vec![127_u8; length];
            for extreme in [i8::MIN, i8::MAX] {
                let weights = vec![extreme; length * 16];
                assert_eq!(
                    products::<16>(&input, &weights),
                    products_scalar::<16>(&input, &weights)
                );
            }
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn every_x86_level_matches_scalar() {
        let mut state = 0x9e6c_63d0_676a_9a99_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let avx2 = std::is_x86_feature_detected!("avx2");
        let avxvnni = avx2 && std::is_x86_feature_detected!("avxvnni");
        let avx512vnni = avx2
            && std::is_x86_feature_detected!("avx512vnni")
            && std::is_x86_feature_detected!("avx512vl");
        for _ in 0..50 {
            let low: [i16; HALF / 2] = std::array::from_fn(|_| next() as i16 % 400);
            let high: [i16; HALF / 2] = std::array::from_fn(|_| next() as i16 % 400);
            let mut expected = [0; HALF / 2];
            pairwise_scalar(&low, &high, &mut expected);
            if avx2 {
                let mut out = [0; HALF / 2];
                // SAFETY: AVX2 was detected.
                unsafe { simd::pairwise_avx2(&low, &high, &mut out) };
                assert_eq!(out, expected);
            }

            let input: [u8; HALF] = std::array::from_fn(|_| {
                if next() % 3 == 0 {
                    (next() % 128) as u8
                } else {
                    0
                }
            });
            let weights: Vec<i8> = (0..FC0_OUTPUTS * HALF).map(|_| next() as i8).collect();
            let dense_input: Vec<u8> = (0..64).map(|_| (next() % 128) as u8).collect();
            let dense_weights: Vec<i8> = (0..64 * 32).map(|_| next() as i8).collect();
            let sparse = first_layer_scalar(&input, &weights);
            let dense = products_scalar::<32>(&dense_input, &dense_weights);
            // SAFETY: each version runs only when its features were detected.
            unsafe {
                if avx2 {
                    assert_eq!(simd::first_layer_avx2(&input, &weights), sparse);
                    assert_eq!(
                        simd::products_avx2::<32>(&dense_input, &dense_weights),
                        dense
                    );
                }
                if avxvnni {
                    assert_eq!(simd::first_layer_avxvnni(&input, &weights), sparse);
                    assert_eq!(
                        simd::products_avxvnni::<32>(&dense_input, &dense_weights),
                        dense
                    );
                }
                if avx512vnni {
                    assert_eq!(simd::first_layer_avx512vnni(&input, &weights), sparse);
                    assert_eq!(
                        simd::products_avx512vnni::<32>(&dense_input, &dense_weights),
                        dense
                    );
                }
            }
        }
    }
}
