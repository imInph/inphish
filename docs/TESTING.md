# Engine testing

Run the normal checks:

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --release
```

The full published perft suite runs separately:

```sh
cargo test --release -p inphzugzwang-core --test perft -- --ignored
```

`tests/perft/standard.txt` contains the starting position to depth 6, Kiwipete to depth 5, and positions 3–6 at their specified depths. `tests/perft/chess960.txt` contains Chess960 positions at depths 3 and 5. These counts come from the Chess Programming Wiki's [standard](https://chessprogramming.org/Perft_Results) and [Chess960](https://chessprogramming.org/Chess960_Perft_Results) perft tables. `tests/perft/chess960_starts.txt` records all 960 starting layouts at depth 3, cross-checked against Stockfish 19. The normal test suite runs the quick subsets. Slider tests compare every blocker subset against direct ray tracing. Position tests check FEN round trips, all hash keys, exact make/unmake, draw rules, and Chess960 castling.

The deterministic FEN mutation test runs with `cargo test --release`. For coverage-guided fuzzing, install `cargo-fuzz` and a nightly Rust toolchain, then run:

```sh
cargo +nightly fuzz run fen -- -max_total_time=30
```

The engine itself builds on stable Rust. The fuzz harness is an independent workspace and does not add a runtime dependency to the engine.

The release test suite includes UCI subprocess smoke and edge-case tests (ponder and ponderhit, illegal moves in `position`, `go` before `position`, node and movetime limits, quit during an infinite search) and a bench signature check. Run them separately with:

```sh
cargo test --release -p inphish --test uci
cargo test --release -p inphish --test bench
target/release/inphish bench
```

The bench searches at depth 13 by default, and its signature is `1427151` nodes. It must match in debug and release builds and on supported platforms.

The first search SPRT compared PVS with the preceding alpha-beta revision at 8+0.08, one thread per engine, without a hash table. It accepted H1 on [0, 5] Elo after 988 paired-opening games: 549 wins, 364 losses, 75 draws, LLR 2.96 against ±2.94 bounds. The estimated gain was 65.83 ± 18.56 Elo (95%). All 988 games terminated normally. This measures the change, not an absolute rating.

The transposition-table SPRT compared the 16 MiB default table against the preceding hashless revision at 8+0.08 and one thread per engine. It accepted H1 on [0, 5] Elo after 536 paired-opening games: 350 wins, 141 losses, 45 draws, LLR 2.95 against ±2.94 bounds. The estimated gain was 143.04 ± 29.00 Elo (95%). All counted games terminated normally; fastchess also wrote one normal, unpaired game to the PGN while stopping.

The killer-move SPRT compared two quiet killers per ply against the preceding transposition-table revision at 8+0.08, Hash 16 MiB, and one thread per engine. It accepted H1 on [0, 5] Elo after 1,804 paired-opening games: 948 wins, 769 losses, 87 draws, LLR 2.95 against ±2.94 bounds. The estimated gain was 34.59 ± 13.10 Elo (95%). All games terminated normally. The bench signature changed from `686260` to `499138`.

The direct tactical move generator was compared with the preceding revision at 8+0.08, Hash 16 MiB, and one thread per engine. The run was stopped after 980 games: 471 wins, 460 losses, 49 draws, LLR 0.08 against ±2.94 bounds on [0, 5] Elo. It was inconclusive, so no strength gain is claimed. The bench signature changed from `499138` to `487865`.

## Development matches

Correctness checks remain required. For search and evaluation changes, run a short paired match after a meaningful batch of work or at a phase boundary. On the development Mac, use at most 40 games at 1+0.01 with two concurrent games and a 20-minute wall-clock cap. Record completed games, wins, losses, draws, time control, and any abnormal termination. Stop at the cap rather than extending the run. A small match is a regression signal, not an Elo measurement or proof that a change is stronger.

The first bounded match after adding the tapered evaluation and selective search, with the short-clock fix, played 20 games against Morstilia 6.0.0 at 1+0.01, Hash 16 MiB, one thread, two concurrent games, and ten openings from the development EPD set with colors swapped: 20 wins, 0 losses, 0 draws, all terminated normally. A MaiEngine batch at 1+0.01 on the preceding build ended with 17 of 20 games lost on time by MaiEngine, which spends about 50 ms per move regardless of its clock, so that control does not measure play against it.

The release matches used revision `9bb9790` at 10+0.1, Hash 16 MiB, one thread, two concurrent games, and the same ten openings with colors swapped. Against Morstilia 6.0.0: 19 wins, 0 losses, 1 draw (19.5 of 20). Against MaiEngine: 18 wins, 1 loss, 1 draw (18.5 of 20). All 40 games ended by checkmate or threefold repetition, with no time losses, crashes, or illegal moves. The 0.1.0 version bump that followed changes only the reported version.

`tests/openings/balanced.epd` holds 28 common, roughly equal opening positions of eight to ten plies, each labelled with its ECO code and move sequence; a test checks that every line parses. `tools/match.sh` builds a git revision in a temporary directory, freezes the binary, and plays it against a named opponent through fastchess on that book with colors swapped:

```sh
MATCH_FASTCHESS=/path/to/fastchess \
MATCH_OPPONENT_OPTIONS="option.Hash=16 option.Threads=1 option.BookEnabled=false" \
tools/match.sh main Morstilia-6 /path/to/morstilia
```

It defaults to 20 games at 1+0.01 with two concurrent games and always stops at 20 minutes of wall clock. It refuses a slower control, more than 40 games, or more concurrency unless `MATCH_OWNER_APPROVED=yes` records a specific owner approval. The PGN, log, bench line, and frozen binary go to an `inphish-evidence/` directory beside the repository, or to `MATCH_EVIDENCE` when set. The script prints the score and a count of game terminations. An earlier revision can be the opponent by passing its frozen binary as the opponent command.

`tests/openings/chess960.epd` holds ten Chess960 starting layouts, every 96th from `tests/perft/chess960_starts.txt` starting at index 5. `MATCH_VARIANT=fischerandom` with `MATCH_OPENINGS` pointing at that file plays them as Chess960; fastchess then turns on `UCI_Chess960` for both engines. Morstilia 6.0.0 and MaiEngine do not offer Chess960, so Chess960 games are played against Stockfish or earlier revisions.

The first batch on this book, revision `f52f88a` (0.1.0) at 1+0.01, scored 19 wins, 0 losses, 1 draw against Morstilia 6.0.0 (19 checkmates, one threefold repetition) and 20 wins against MaiEngine, of which 18 were MaiEngine time forfeits and 2 checkmates. MaiEngine results at 1+0.01 therefore say little about its play.

## Evaluation tuning

`tools/tune` fits the evaluation weights to game results (Texel tuning). It replays fastchess PGNs through the engine's own move generator, skips games not ended normally or by adjudication, keeps every third position after ply 16 that is not in check and has no capture winning material by static exchange, fits the sigmoid scale, and runs full-batch Adam with an L2 pull toward the starting weights. Material stays fixed because it is collinear with the piece-square entries. One tenth of the positions is held out for validation.

```sh
cargo run --release -p inphzugzwang-tune -- --epochs 1000 --prior 1e-8 \
    crates/inphzugzwang-eval/src/weights.rs games/*.pgn
```

The first run used 14,125 older inphish games (89,270 positions). Without a prior the fit collapsed middlegame material and moved piece-square entries by hundreds of centipawns. With a prior of 1e-8 the validation loss fell from 0.1186 to 0.1160, but the fully tuned weights scored 15 of 40 against 0.1.0 in a 1+0.01 batch (13 wins, 23 losses, 4 draws), so they were not adopted. Those games came from weaker revisions on lopsided random openings, which is the likely limit. Only the new threat, hanging-piece, outpost and passed-pawn king-distance terms were enabled, at moderate values guided by that fit; that build scored 21.5 of 40 against 0.1.0 (15 wins, 12 losses, 13 draws, all normal terminations), which is no measurable change either way.

## Search changes after 0.1.0

Each candidate played 40 games at 1+0.01 against the preceding build (Hash 16 MiB, two concurrent games, 20 balanced openings with colors swapped). Transposition-table probing and storing in quiescence scored 21.5 of 40 (14 wins, 11 losses, 15 draws) and was kept as a standard, neutral change. Adding an improving flag to reverse futility, late move pruning, and late move reductions on top of it scored 15 of 40 (6 wins, 16 losses, 18 draws) and was dropped. Aspiration windows from depth 5, starting at 25 centipawns around the previous score and doubling on each fail, scored 25 of 40 against the quiescence-table build (17 wins, 7 losses, 16 draws, all normal terminations). The depth-4 bench does not reach them, so the signature is unchanged. A one-ply continuation history, added to quiet-move ordering and to the history bonus and penalty, scored 21.5 of 40 against the aspiration build (18 wins, 15 losses, 7 draws) and was kept as a standard, neutral change.

## 1.0.0 release checks

Revision `7c66dd8` (1.0.0, bench 86020) played through `tools/match.sh` at 1+0.01, Hash 16 MiB, two concurrent games, on the balanced book with colors swapped. Against 0.1.0 (`f52f88a`), 40 games: 26 wins, 6 losses, 8 draws, 30 of 40, with 14 opening pairs won and 3 lost. Against Morstilia 6.0.0, 20 games: 18 wins, 0 losses, 2 draws (18 checkmates, 2 threefold repetitions). Against MaiEngine, 20 games: 20 wins, of which 16 were MaiEngine time forfeits and 4 checkmates; inphish lost no game on time. These are small samples and not Elo measurements; the MaiEngine result mainly reflects its clock handling at this control.

Longer matches and formal SPRTs are optional when a specific strength question warrants them and sufficient compute is available. An undecided SPRT remains inconclusive even if its point estimate is positive.

## Win, draw and loss estimates

`UCI_ShowWDL` reports win, draw and loss chances from a logistic model of the score, `win = 1 / (1 + exp((340 - cp) / 236))` with the loss chance mirrored and the draw chance the remainder. `tools/wdl_fit.py ../inphish-evidence nnue-selfplay` fitted the two constants by maximum likelihood to 4,962 evaluations from 40 games of the network build (`4d6d3cc`) against itself at 1+0.01, skipping the first 16 plies, mate scores and scores beyond 12 pawns. At an even score it gives 191 wins, 617 draws and 191 losses per thousand. Forty games is a small basis and it describes fast self-play, so the figures are a rough guide. The hand-written evaluation of 2.0 had its own fit, 132 and 152 from about 300 games.

## Search changes after 1.0.0

Each change played the frozen 1.0.0 binary through `tools/match.sh` at 1+0.01, Hash 16 MiB, two concurrent games, on the balanced book with colors swapped. These samples only screen for clear regressions.

Mate distance pruning does not change the bench and was not matched separately. The counter-move table (bench 85451) scored 9.5 of 20 (7 wins, 8 losses, 5 draws). Pawn-structure correction history on top of it (bench 86212) scored 8 of 20 (6 wins, 10 losses, 4 draws) on the first ten openings and 19 of 40 (14 wins, 16 losses, 10 draws) on the first twenty. Both are standard techniques, neither result is distinguishable from an even score, and both were kept.

Two changes were rejected. A lazily scored, selection-picked move list gave no speed gain at bench depth 8 (about 2.24 against 2.31 million nodes per second over three alternating runs) and searched more nodes. Singular extensions from depth 7, with a margin of two centipawns per ply and multi-cut, scored 15.5 of 40 (7 wins, 16 losses, 17 draws) against 1.0.0, below the 19 of 40 without them.

Lazy SMP (`a47abbd`) with two threads against the same build with one thread, 20 games at 1+0.01 with one game at a time: 8 wins, 5 losses, 7 draws (11.5 of 20), with no time losses.

`UCI_Elo` was calibrated against Stockfish 19 at the same `UCI_Elo`, 20 games at 1+0.01 on the balanced book. A first curve (1,000 nodes doubling every 128 Elo, weakness from 138) scored 1 of 20 at 1600 and 14.5 of 20 at 2200. A second (doubling every 240 Elo, weakness from 107) scored 3 and 6. The adopted curve (2,000 nodes doubling every 240 Elo, weakness from 91) scored 7 of 20 at 1600 (7 wins, 13 losses) and 13 of 20 at 2200 (12 wins, 6 losses, 2 draws). The setting is therefore approximate, within very roughly 150 Elo of Stockfish's scale at this time control. With the network in 3.0 the same curve was far too strong (17 of 20 at 1600, 14.5 at 2200), so the budget was lowered to 600 nodes at the lowest setting, doubling every 240 Elo, which scored 12.5 of 20 at 1600 (12 wins, 7 losses, 1 draw) and 13 of 20 at 2200 (13 wins, 7 losses).

## Stockfish ladder

Stockfish 19 (the official `sf_19` macOS build) with `UCI_LimitStrength` on and a given `UCI_Elo` serves as a graded opponent, passed through `MATCH_OPPONENT_OPTIONS="option.UCI_LimitStrength=true option.UCI_Elo=N option.Hash=16"`. Stockfish calibrates `UCI_Elo` at much longer time controls, so at 1+0.01 the numbers are labels for rungs, not ratings, and 20 games per rung give only a rough position.

Version 1.0.0 (`62b57fd`, bench 86020), 20 games per rung at 1+0.01 on the balanced book with colors swapped:

| UCI_Elo | Wins | Losses | Draws | Score |
|---|---|---|---|---|
| 2000 | 15 | 4 | 1 | 15.5 |
| 2200 | 17 | 2 | 1 | 17.5 |
| 2400 | 10 | 7 | 3 | 11.5 |
| 2600 | 10 | 6 | 4 | 12.0 |
| 2800 | 1 | 15 | 4 | 3.0 |
| 3000 | 0 | 15 | 5 | 2.5 |

All 120 games ended by checkmate or a draw rule. The even score falls between the 2600 and 2800 rungs.

Revision `0f78f08`, which adds the Chess960 option, played Stockfish at `UCI_Elo` 2400 on the Chess960 book with `MATCH_VARIANT=fischerandom`: 6 wins, 13 losses, 1 draw. All games ended by checkmate or repetition with no illegal move, which is the point of the check.

## 2.0 candidate checks

Revision `4c52854` (bench 86212), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colors swapped unless noted.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| 1.0.0 | 40 | 8 | 16 | 16 | 16.0 |
| Morstilia 6.0.0 | 20 | 20 | 0 | 0 | 20.0 |
| MaiEngine | 20 | 20 | 0 | 0 | 20.0 |
| Stockfish 19, `UCI_Elo` 2400 | 20 | 13 | 5 | 2 | 14.0 |
| Stockfish 19, `UCI_Elo` 2600 | 20 | 10 | 5 | 5 | 12.5 |
| Stockfish 19, `UCI_Elo` 2800 | 20 | 4 | 12 | 4 | 6.0 |
| Stockfish 19, `UCI_Elo` 2400, Chess960 book | 20 | 11 | 9 | 0 | 11.0 |

All Morstilia games ended in checkmate. 17 of the MaiEngine games were MaiEngine time forfeits, as with 1.0.0. inphish lost no game on time and made no illegal move. On the same three ladder rungs 1.0.0 scored 26.5 of 60 and this candidate 32.5 of 60. Against 1.0.0 directly, the same search (counter moves and correction history, which Lazy SMP, MultiPV and strength limiting leave unchanged at one thread and default options) has now scored 43 of 100 over three samples, and a build with correction history switched off scored 18.5 of 40. Neither measure separates the candidate from 1.0.0: at these sample sizes it plays at about the same strength, and its additions are features rather than a measured strength gain.

## Network evaluation

`tests/nnue/reference.txt` lists 2,253 positions with three values that Stockfish 19 computes for them with `nn-1a298aa575a0`, in internal units for the side to move: the network's piece-square and positional outputs, each divided by 16, and `Eval::evaluate` with no optimism, left out in check. `tools/nnue_reference.py` produced it from a local Stockfish 19 build extended by one UCI command, `rawnnue`, printing all three. The positions are the perft suites, ten Chess960 starts, the balanced book, and every seventh position of 170 random playouts. inphish's inference matches every value exactly. A second test derives each accumulator from its parent along every line to depth 3 from the standard and Chess960 perft positions, over 100,000 moves, with the changed threats and pawn pairs found around the squares each move changes and king moves refreshed through the cache shared across the walk, and compares values and piece-square sums with an accumulator computed from scratch. Two more compare the vector dot products and the sparse first layer with plain loops on random and extreme inputs. The Linux and Windows CI jobs run these tests on x86-64 with AVX2. Until 5.0 the references came in the same way from Stockfish 15.1 and `nn-ad9b42354671`, and before 4.0 from Stockfish 13 and `nn-62ef826d1a6d`.

The Polyglot tests check keys against the nine published with the book format, including en-passant cases, and a position whose only pawn next to a double-pushed pawn is pinned, whose key must still include the en-passant file as the format specifies. Others read weighted moves and castling, given as the king taking its rook, from a small book, skip a colliding illegal move, and reject malformed files. The UCI test checks the book options, that the book is off by default and used only for ordinary searches within the book depth, and that `BookFile` loads a one-entry book. The book builder's own tests read Lichess movetext with clock comments, disambiguation and promotions.

## 3.0 candidate checks

Revision `e2e9f0b` (bench 79837), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colors swapped unless noted.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| 2.0.0 | 40 | 33 | 4 | 3 | 34.5 |
| Morstilia 6.0.0 | 20 | 18 | 0 | 2 | 19.0 |
| MaiEngine | 20 | 20 | 0 | 0 | 20.0 |
| Stockfish 19, `UCI_Elo` 2600 | 20 | 15 | 3 | 2 | 16.0 |
| Stockfish 19, `UCI_Elo` 2800 | 20 | 9 | 7 | 4 | 11.0 |
| Stockfish 19, `UCI_Elo` 3000 | 20 | 2 | 11 | 7 | 5.5 |
| Stockfish 19, `UCI_Elo` 2800, Chess960 book | 20 | 7 | 9 | 4 | 9.0 |

15 of the MaiEngine games were MaiEngine time forfeits. inphish lost no game on time and made no illegal move. Earlier builds on the way scored 14 of 20 (plain arithmetic, `c975ff3`) and 34 of 40 (vector dot products, `4d6d3cc`) against 2.0.0, and the latter scored 22 of 40 against itself. The even score against the Stockfish ladder moved from between 2600 and 2800 for 1.0 and 2.0 to between 2800 and 3000.

## Tablebases

`tests/syzygy/reference.txt` lists 4,000 random legal positions with at most five pieces, 426 of them with an en passant capture available, and the WDL and DTZ values that a local Stockfish 13 build probes for them with the 3-5 piece tables from tablebase.lichess.ovh. `tools/syzygy_reference.py` produced it through one added UCI command, `tbprobe`, printing `probe_wdl` and `probe_dtz` with their states, and used inphish to reject illegal positions. Stockfish 13 fails 26 of the probes although the tables are present; Stockfish 19's search agrees with inphish on the four of them checked. With `SYZYGY_PATH` set, the ignored test matches every one of the other 3,974 exactly and checks that probing leaves the position unchanged. A UCI test covers the option and, when `SYZYGY_PATH` is set, a tablebase root score and in-search hits.

## 3.1 candidate checks

Revision `4fa2d64` (bench 79837) with `SyzygyPath` set to the 3-5 piece tables, one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colors swapped: 21.5 of 40 against 3.0.0 (13 wins, 10 losses, 17 draws) and 20 of 20 against Morstilia 6.0.0, all checkmates. Its parent `685736a` scored 19.5 of 40 against 3.0.0, 18 of 20 against Morstilia and 20 of 20 against MaiEngine (12 MaiEngine time forfeits). One of the two Morstilia losses was a tablebase win, KQ against KR, thrown away because with about 50 ms left the engine played the first legal move without searching; `4fa2d64` replaced that with a 1,000-node search. inphish lost no game on time. Few games at this control reach five pieces, so the tables are not expected to change the score measurably.

## Ladder for the early releases and version comparison

After 3.1.0 the early releases were placed on the same Stockfish 19 ladder, 20 games per `UCI_Elo` setting on the balanced book with colors swapped.

0.1.0 (`f52f88a`, bench 95766) at 1+0.01: 15.5 of 20 at 2200 (15 wins, 4 losses, 1 draw), 12.5 at 2400 (11, 6, 3), 9.5 at 2600 (8, 9, 3), 2 at 2800 (1, 17, 2). At 10+0.1, with the owner's approval for the slower control: 19 of 20 at 2300 (19, 1, 0) and 14.5 at 2600 (14, 5, 1).

0.1.0-preview.2 (`8c5362e`, bench 499138) at 1+0.01 scored 1 of 80 at 1320, 1500, 1800 and 2000; 47% of its moves were instant moves at depth 0, the clock bug fixed in 0.1.0. At 10+0.1, where 7% of its moves were instant: 13 of 20 at 1500 (13, 7, 0) and 7.5 at 1900 (7, 12, 1).

One Elo per version was fitted by maximum likelihood to all its rungs with the logistic Elo model, and the ranges are 95% intervals from the Fisher information. At 1+0.01, with the ladder results recorded above for the later versions: 0.1.0 2494 ± 90 (80 games), 1.0.0 2521 ± 84 (120), 2.0.0 2635 ± 97 (60), 3.0.0 2835 ± 97 (60). At 10+0.1: preview.2 1712 ± 126, 0.1.0 2777 ± 152 (40 games each).

3.1.0 (`f74ffe8`) with the 3-5 piece tables against the frozen 1.0.0 and 2.0.0 builds, 40 games each at 1+0.01: 36 of 40 against 1.0.0 (35 wins, 3 losses, 2 draws) and 38.5 of 40 against 2.0.0 (38, 1, 1), all normal terminations.

## 4.0 speed changes

Changes meant only to make the search faster were accepted when the depth-4 bench signature stayed the same, so the search itself is unchanged, and the node rate went up. The rate was measured by fixed depth-15 searches from a fresh table on five positions on an Apple M2, since the bench finishes too quickly to time. Generating moves into one list per ply instead of returning a new list at every node raised it from 1.55 to 1.92 million nodes per second, probing the transposition table before generating moves to 1.95 million, and computing the network's hidden layers four rows at a time to 2.07 million. The Stockfish 15.1 network then ran at 1.53 million, and needed 21% fewer nodes to reach the same depth. A lazily updated accumulator, computed only when a node is evaluated, was no faster and was dropped.

## Search changes after 3.1

`tests/openings/random8.epd` holds 300 openings of eight random plies from the start position, each within 50 centipawns by Stockfish 15.1 at depth 12, produced by `tools/random_openings.py`. The balanced book's 28 openings allow only one 40-game batch, so later checks take consecutive blocks of 20 random openings with colors swapped. Every change was played against its parent at 1+0.01, Hash 16 MiB, one thread; a change was kept at 22 of 40 or better, and one scoring 18 to 22 was played again on new openings and kept at 41 of 80.

| Change | Openings | Wins | Losses | Draws | Score | Kept |
|---|---|---|---|---|---|---|
| Stockfish 15.1 network, `dfbfc45`, against the speed changes | balanced | 20 | 4 | 16 | 28.0 | yes |
| Capture history, a second continuation history, history-weighted reductions | balanced | 3 | 6 | 31 | 18.5 | |
| The same, second batch | random 1-20 | 11 | 9 | 20 | 21.0 | no, 39.5 of 80 |
| Capture history alone | random 21-40 | 6 | 12 | 22 | 17.0 | no |
| Stored scores for pruning, internal iterative reduction, history and static-exchange pruning, delta pruning, `49416d7` | random 41-60 | 13 | 9 | 18 | 22.0 | yes |
| Cut-node reductions and ProbCut, `5582e0c` | random 61-80 | 13 | 12 | 15 | 20.5 | |
| The same, second batch | random 81-100 | 11 | 7 | 22 | 22.0 | yes, 42.5 of 80 |

These are directional checks, not Elo measurements; the kept pruning changes cleared the threshold narrowly. With the new network the `UCI_Elo` limiter was too strong, 17 of 20 at 1600 and 15.5 at 2200 against Stockfish 19 at the same setting, so its node budget went from 600 to 200 at the lowest setting, which scored 14 of 20 at 1600 (14 wins, 6 losses) and 13 at 2200 (11 wins, 5 losses, 4 draws). With the engine now far above the old 2600 limit, the highest setting was raised to 3000. Letting the move weakening run out at 3000 instead of 2600 made the curve too steep, 5 of 20 at 1600 and 15 at 2200, so the weakening still runs out at 2600 and above it only the node budget grows. The settings up to 2600 then behave exactly as calibrated above, and the new range scored 8 of 20 at 2800 (6 wins, 10 losses, 4 draws) and 9.5 at 3000 (8 wins, 9 losses, 3 draws). The win, draw and loss model was refitted to 18,808 evaluations from 160 games between builds with the new network. At 1+0.01 the candidate ended its games with 0.13 seconds of its clock on average and never less than 0.03, so time management was left as it was.

## 4.0 candidate checks

Revision `5582e0c` (bench 66999), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colors swapped unless noted.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| 3.1.2 | 40 | 25 | 1 | 14 | 32.0 |
| Morstilia 6.0.0 | 20 | 20 | 0 | 0 | 20.0 |
| MaiEngine | 20 | 20 | 0 | 0 | 20.0 |
| Stockfish 19, `UCI_Elo` 2800 | 20 | 16 | 1 | 3 | 17.5 |
| Stockfish 19, `UCI_Elo` 3000 | 20 | 10 | 3 | 7 | 13.5 |
| Stockfish 19, `UCI_Elo` 3190 | 20 | 4 | 5 | 11 | 9.5 |
| Stockfish 19, `UCI_Elo` 2800, Chess960 book | 20 | 11 | 6 | 3 | 12.5 |

All Morstilia games ended in checkmate. 11 of the MaiEngine games were MaiEngine time forfeits; MaiEngine was rebuilt from its repository at `3d710dc` with the .NET 10 SDK. inphish lost no game on time and made no illegal move. The ladder fit over the three rungs is 3149 ± 102 at 1+0.01, against 2835 ± 97 for 3.0.0; 3190 is Stockfish's highest `UCI_Elo`, so the estimate leans on the top rung. The network build `dfbfc45` alone had scored 14 of 20 at 3000 (10 wins, 2 losses, 8 draws). Matches from 4.0 on used fastchess 1.8.2-alpha built from source.

## 5.0 candidate checks

The Stockfish 19 network (`d73c0a8`, bench 74474) against 4.0.0 at 1+0.01, Hash 16 MiB, balanced book: 40 games, 17 wins, 11 losses, 12 draws, 23 of 40, although it searched about 672,000 nodes per second on a middlegame position against 1.29 million for 4.0.0 (Stockfish 19 itself runs at about 1.03 million on the same machine).

With the new network `UCI_Elo` kept 12 of 20 at 1600 but scored 17.5 of 20 at 2200 against Stockfish 19 at the same setting, so the single rule of 200 nodes doubling every 240 Elo was replaced by node budgets interpolated between calibration points. Tried budgets, as base-2 logarithms of nodes: 2200 at 9.4 scored 4 of 20 and at 10.3 12.5 of 20; 2600 at 11.0 scored 10.5 of 20; 3000 at 13.6 scored 5 of 20 and at 14.6 10 of 20; 2800 at 13.3 scored 14.5 of 20. The adopted points are 1320 at 7.4, 1600 at 8.4, 2200 at 10.3, 2600 at 11.0, 2800 at 12.8 and 3000 at 14.6, and on `18dbaeb` scored 13.5 of 20 at 1600 (13 wins, 6 losses, 1 draw) and 10.5 at 2800 (9 wins, 8 losses, 3 draws).

Revision `18dbaeb` (bench 74474), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colours swapped unless noted, opening book off.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| Morstilia 6.0.0 | 20 | 20 | 0 | 0 | 20.0 |
| MaiEngine | 20 | 20 | 0 | 0 | 20.0 |
| Stockfish 19, `UCI_Elo` 3000 | 20 | 15 | 3 | 2 | 16.0 |
| Stockfish 19, `UCI_Elo` 3190 | 20 | 9 | 4 | 7 | 12.5 |
| Stockfish 19, `UCI_Elo` 2800, Chess960 book | 20 | 16 | 1 | 3 | 17.5 |

All Morstilia games ended in checkmate. 15 of the MaiEngine games were MaiEngine time forfeits. The tagged revision `0ee502d` (bench 74474) then played the newer versions of both engines with their own opening books off (`option.BookEnabled=false` and `option.OwnBook=false`): 20 of 20 against Morstilia v7-pre (repository `511a656`, reporting Morstilia 7.0.0), all checkmates, and 20 of 20 against Mai V2 (repository `e5d71bc`, run through its `maiengine-uci` script), 9 of them Mai V2 time forfeits. inphish lost no game on time and made no illegal move. The ladder fit over the two rungs is 3264 ± 123 at 1+0.01, against 3149 ± 102 for 4.0.0 over three; 3190 is Stockfish's highest `UCI_Elo`, so the estimate leans on the top rung. The win, draw and loss model was refitted to 4,674 evaluations from 40 self-play games of `18dbaeb` on the random openings, 27 of them drawn; the earlier fits had been held at the edge of the search grid, which is now wider.

## 6.0 changes and candidate checks

The search was rebuilt as a port of Stockfish 19's in steps, each measured at 1+0.01, Hash 16 MiB, on the balanced book with colours swapped. A first rebuild on Stockfish 15.1's structure with lazily updated accumulators, kept histories and Stockfish's time management (`7d02157`) scored 30 of 40 against 5.0.0 (22 wins, 2 losses, 16 draws). Stockfish 19's correction histories on that base scored 35 of 80 against it and were dropped in favour of porting Stockfish 19's search as a whole (`386e345`), which scored 49.5 of 80 against `7d02157` (30 wins, 11 losses, 39 draws). Four of those games ended in a panic: after a node returned early on a coming repetition, a stale principal variation from another position was reported; lines are now cleared first (`ec05f62`) and the next 60 games against 5.0.0 scored 53.5 (49 wins, 2 losses, 9 draws) with no failure. A line-by-line comparison with Stockfish 19's source then found six small differences, fixed in `c75c4f5` (bench 2408299), which scored 80.5 of 160 against `833c2da` in two batches of 80.

Changes meant only to make the search faster kept the bench signature at 2408299, so the search itself is unchanged; they were timed as the best of several alternating depth-13 bench runs against the preceding build. Lending move lists to the picker instead of building two per node gained about 1.6%; recording the threats a move changes as it is made and updating accumulators only when a position is evaluated, one perspective at a time, about 10%; finding the first layer's nonzero inputs with a bitmask cut the evaluation of a cached accumulator from about 333 to 280 ns; keeping each king's slider blockers about 1%. Counting on six standard positions at depth 13, Stockfish 19 did 0.94 accumulator updates per node with 4.6 changed threat and pair rows per step, and this build 1.06 with 5.6. After them `684707f` scored 20 of 40 against `833c2da` (7 wins, 7 losses, 26 draws) as a check for failures, and had none. With the reference `speed.py` method (one thread, Hash 64, ten seconds on the starting position and a middlegame position) on an Apple M2: `c96a2bc` 794,933 nodes per second, 5.0.0 740,684, Stockfish 19 built for the machine 1,063,635.

Revision `c96a2bc` (bench 2408299, the same play at full strength as the tag; later commits change only the `UCI_Elo` budgets, documents and version), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colours swapped unless noted, opening book off.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| inphish 5.0.0 | 40 | 35 | 0 | 5 | 37.5 |
| Stockfish 19, `UCI_Elo` 3000 | 20 | 18 | 0 | 2 | 19.0 |
| Stockfish 19, `UCI_Elo` 3190 | 20 | 17 | 0 | 3 | 18.5 |
| Stockfish 19, full strength | 20 | 2 | 6 | 12 | 8.0 |
| Stockfish 19, `UCI_Elo` 2800, Chess960 book | 20 | 20 | 0 | 0 | 20.0 |
| Morstilia 6.0.0 | 20 | 20 | 0 | 0 | 20.0 |
| MaiEngine | 20 | 20 | 0 | 0 | 20.0 |
| Morstilia v7-pre, book off | 20 | 20 | 0 | 0 | 20.0 |
| Mai V2, book off | 20 | 20 | 0 | 0 | 20.0 |
| Mai v3, network by path | 20 | 6 | 1 | 13 | 12.5 |

All Morstilia games ended in checkmate; 15 of the MaiEngine games and 3 of the Mai V2 games were their time forfeits. Every other game ended normally. inphish lost no game on time and made no illegal move. The ladder fit over the two rungs is 3588, with a 95% range of 3397 to 3864, against 3264 for 5.0.0; both rungs are near the top of Stockfish's `UCI_Elo` scale, so the estimate is loose, and the full-strength result places 6.0.0 somewhat below Stockfish 19 at this control. 5.0.0 scored 1.5 of 20 against Mai v3 in the same setup (0 wins, 17 losses, 3 draws).

Mai v3 was also played with its own `tools/match.py` and openings (`openings2.epd`), Hash 64 for both engines and two concurrent games: at 1+0.01, 40 games, 6.0.0 scored 24 (14 wins, 6 losses, 20 draws) and 5.0.0 6.5 (0 wins, 27 losses, 13 draws); at 10+0.1, 60 games, 6.0.0 scored 36 (12 wins, 0 losses, 48 draws) and 5.0.0 14.5 (0 wins, 31 losses, 29 draws). No time losses on either side.

`UCI_Elo` was recalibrated against Stockfish 19 at the same setting, 20 games per point. The 5.0.0 budgets (base-2 logarithms of nodes 7.4, 8.4, 10.3, 11.0, 12.8 and 14.6 at 1320, 1600, 2200, 2600, 2800 and 3000) scored 14, 11.5, 11, 10, 12 and 14.5 of 20 on `c96a2bc`. The budgets were lowered to 6.7, 8.2, 10.15, 11.0, 12.45 and 13.7, which scored 11 of 20 at 1320, 8 at 2800 and 15 at 3000, and then to 12.6 at 2800 and 13.1 at 3000, which scored 12 and 13.5 of 20. At the top of the scale the result barely follows the node budget at this control, and 20 games per point leave about two points of noise either way.

## 6.1 changes and candidate checks

Changes meant only to make the search faster kept the bench signature at 2408299, and were timed as for 6.0 and with `speed.py`. Prefetching the transposition-table cluster before a move is made, from a key predicted from the move as Stockfish's `prefetch_key` does, prefetching the new position's correction entries after it, precomputed piece hashes, keeping the en passant part of the key in the position so that a move no longer copies the previous state to find it, and applying a refresh-cache entry's differing pieces in one pass raised `speed.py` from 812,000 to 861,000 nodes per second (`34b4d5a`); profiling showed the table probe falling from about 5% of the time to 1%. Four more were measured and dropped: checking squares kept per position (no change), updating both perspectives in one step as Stockfish's `forward_update_incremental_both` does (0.3% on bench, slower with `speed.py`), branchless threat indexing on its own (no change, kept only as part of `34b4d5a`), and testing king moves for legality only when the picker reaches them, which changed the node count (bench 1970333) and was not faster.

`Contempt` was tried at 0, 10, 20 and 35 centipawns against Mai v3 at 1+0.01, 120 games each on the first 60 openings of `random8-300.epd` with colours swapped: 79.5, 74.5, 79.5 and 79.0 points. None beat 0, which stays the default. Aiming for 25% more time per move, since inphish ended these games with a median 0.40 s of its base time left against Mai v3's 0.21 s, scored 74.5 of 120 on the same openings and was dropped.

Revision `d735235` (bench 2408299, the play of 6.0.0), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colours swapped unless noted, opening book off.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| inphish 6.0.0 | 40 | 3 | 3 | 34 | 20.0 |
| Stockfish 19, `UCI_Elo` 3190 | 20 | 20 | 0 | 0 | 20.0 |
| Stockfish 19, full strength | 20 | 2 | 5 | 13 | 8.5 |
| Stockfish 19, `UCI_Elo` 2800, Chess960 book | 20 | 20 | 0 | 0 | 20.0 |
| Morstilia 6.0.0 | 20 | 20 | 0 | 0 | 20.0 |
| MaiEngine | 20 | 20 | 0 | 0 | 20.0 |
| Morstilia v7-pre, book off | 20 | 20 | 0 | 0 | 20.0 |
| Mai V2, book off | 20 | 20 | 0 | 0 | 20.0 |
| Mai v3, network by path, Hash 16 | 20 | 10 | 0 | 10 | 15.0 |

With its default Hash of 64 MiB Mai v3 scored 6 of 20 (inphish 10 wins, 2 losses, 8 draws). 9 of the MaiEngine games and 3 of the Mai V2 games were their time forfeits; every other game ended normally. inphish lost no game on time and made no illegal move. 20 of 20 at 3190 leaves no finite ladder fit.

## 6.2 changes and candidate checks

6.2 ports the search changes between Stockfish 19 and its development build `dev-20260930-49ea5ded`, leaving the network for later. In three commits the bench signature went from 2408299 to 2308506 (the late-move extension limit, `0d0649d`), 1518654 (the gains, `8d65d39`; the time change `66264f5` leaves it unchanged) and 1457280 (the simplifications, `efe905e`). A debug build searched four positions for 20 seconds each without an overflow or assertion. With 10 seconds against 30 on the opponent's clock, the first search from the same position used 199,000 nodes against 321,000 with equal clocks. Alternating 10-second runs at Hash 64 on two positions gave about 736,000 nodes per second against 728,000 for 6.1.0, which is within the noise of the fanless machine.

Revision `efe905e` (bench 1457280, the play of the tag), one thread, Hash 16 MiB, 1+0.01, two concurrent games, balanced book with colours swapped unless noted, opening book off. The opponent set changed: Stockfish 19 at `UCI_Elo` 3190, which 6.1.0 beat 20 to 0, MaiEngine, Mai V2, Morstilia V6 and Morstilia v7-pre were dropped, and Morstilia is now its published 7.0.0 release (`v7`, macOS arm64 asset) with `BookEnabled=false`.

| Opponent | Games | Wins | Losses | Draws | Score |
|---|---|---|---|---|---|
| inphish 6.1.0 | 40 | 9 | 8 | 23 | 20.5 |
| Stockfish 19, full strength | 20 | 0 | 3 | 17 | 8.5 |
| Stockfish 19, `UCI_Elo` 2800, Chess960 book | 20 | 19 | 1 | 0 | 19.0 |
| Mai v3, network by path, Hash 16 | 20 | 8 | 1 | 11 | 13.5 |
| Morstilia 7.0.0, book off | 20 | 20 | 0 | 0 | 20.0 |

Every game ended by checkmate, repetition, the fifty-move rule, insufficient material or stalemate. inphish lost no game on time and made no illegal move. Against 6.1.0 the result is even, as expected for gains of a few Elo each in Stockfish's tests; the other scores are within two points of 6.1.0's.

## Optional SPRT

The runner compares committed revisions with fastchess and a balanced EPD opening set. It builds both revisions in a temporary directory, plays each opening with colors swapped, and writes a PGN to the requested path. It leaves the working tree untouched.

```sh
tools/sprt.sh HEAD HEAD^ /path/to/openings.epd /tmp/inphish-sprt.pgn
```

The default test uses 8+0.08 seconds, one search thread per engine, a 0 to 5 Elo SPRT, and four concurrent games. `SPRT_TC`, `SPRT_ROUNDS`, `SPRT_CONCURRENCY`, `SPRT_ELO0`, `SPRT_ELO1`, and `SPRT_FASTCHESS` override the defaults. Use `SPRT_ELO0=-5 SPRT_ELO1=0` for a non-regression test. Keep the fastchess terminal output and PGN with the result. If the test reaches a decision, record the LLR, bounds, W/L/D counts, time control, and bench signature; otherwise label the result inconclusive.


## 7.0: Open Water

The two pre-releases introduced SFNNv17 (`nn-252f33942263`) and Stockfish development build `49ea5ded`'s evaluation formula, then full UCI pondering, compatible external weights through `EvalFile`, builds without the bundled book, and refitted WDL estimates. The default search remains 6.2's. Bench signature: `1525540`. Bundled and external network-loading paths match the 2,253 reference positions exactly; incremental updates are also compared with fresh evaluation. The UCI tests exercise hit and missed predictions, completed and terminal ponder searches, external network swaps during active and queued searches, failed loads, and restoration of the bundled weights.

The pre.2 regression check on `f0d6a93` scored 23/40 against pre.1 (10 W / 4 L / 26 D), all normal endings. An accumulator prefetch experiment was removed: four alternating trials at Hash 64, one thread and ten seconds per position on two positions averaged 844,070 nodes per second before it and 842,560 with it, with no repeatable gain.

Local formatting, strict linting and the full release test suite pass on the candidate. The build without the bundled book passes its lint, unit, UCI and bench checks too. The 3–5 piece Syzygy reference test passes with the local tables. The WDL fitting tool's three tests pass. The standard binary is restored after checking the smaller build.

### Strength limiting

Baseline `8581e44`, both engines limited to the stated Elo against Stockfish 19: 20 games per point at 1+0.01, Hash 16 MiB, one thread, concurrency 2, first ten balanced openings with colours swapped.

| Setting | Wins | Losses | Draws | Points |
|---|---|---|---|---|
| 1320 | 11 | 9 | 0 | 11/20 |
| 2200 | 5 | 13 | 2 | 6/20 |
| 3000 | 11 | 3 | 6 | 14/20 |

The 1320 budget stays unchanged. The base-2 node budget at 2200 rises from 10.15 to 10.6, and at 3000 falls from 13.1 to 12.7. On `d50ec0f`, separate validation used balanced openings 11–20, again paired: 2200 scored 8/20 (8 W / 12 L / 0 D), and 3000 scored 11.5/20 (8 W / 5 L / 7 D). All 100 calibration games ended normally. Different openings and random move weakening mean these samples do not isolate a causal improvement; the settings remain approximate labels at this short control. The intermediate points, not newly tested, retain 1600 at 8.2, 2600 at 11.0 and 2800 at 12.6; 1320 remains 6.7. No full-strength search rule changed.

### WDL validation

The bundled-network model uses A = 152 and B = 48, fitted to 1,742 sparse evaluations from 120 games against nearby, unweakened opponents, with equal weight per game. Opening groups, including both colours, stay together in a deterministic split. A training-only fit (A = 158, B = 46, 96 games) reduced log loss on 24 held-out games from 0.677 to 0.534 relative to the old A = 714, B = 290 model. The final model reduced log loss on pre.2's 40 new regression games from 0.596 to 0.342, without fitting to them.

On the stable candidate's 80 new games against 6.2.0, full-strength Stockfish and Mai v3, the fixed model reduced log loss from 0.554 to 0.339 across 1,131 sparse evaluations. These are new games, with openings overlapping earlier data; they are not an independent holdout of openings. No refit was made. WDL is approximate, specific to the bundled network at 1+0.01, and not calibrated for arbitrary `EvalFile` weights.

### Release comparisons

Frozen revision `d50ec0f`, 1+0.01, Hash 16 MiB, one thread, books off, concurrency 2, balanced paired openings (the Chess960 opening set for that match). Each batch contained at most 40 games and had a 20-minute wall-clock cap.

| Opponent | Games | Wins | Losses | Draws | Points |
|---|---|---|---|---|---|
| inphish 6.2.0 | 40 | 6 | 4 | 30 | 21 |
| Stockfish 19, full strength | 20 | 3 | 2 | 15 | 10.5 |
| Stockfish 19, UCI_Elo 2800, Chess960 | 20 | 20 | 0 | 0 | 20 |
| Mai v3, network by path, Hash 16 | 20 | 9 | 2 | 9 | 13.5 |
| Morstilia 7.0.0, BookEnabled=false | 20 | 20 | 0 | 0 | 20 |

All 120 release games ended normally, with no crashes, illegal moves or time forfeits. Both Chess960 and Morstilia matches ended entirely in checkmate. These are small regression comparisons, not measured Elo gains. No new unrestricted-strength ladder rating is claimed.

Evidence labels (PGNs and logs are kept outside the repository):

- `20261004-150007-d50ec0f-vs-inphish-6.2.0-v7release-1_0.01`
- `20261004-150059-d50ec0f-vs-SF19-full-v7release-1_0.01`
- `20261004-150127-d50ec0f-vs-SF19-960-elo2800-v7release-1_0.01`
- `20261004-150153-d50ec0f-vs-MaiV3-h16-v7release-1_0.01`
- `20261004-150229-d50ec0f-vs-Morstilia-7-v7release-1_0.01`

The pre-release feature candidate and engine revision `d50ec0f` passed local checks; documentation-and-figure candidate `2567511` passed CI on Linux, Windows and macOS. The release preparation that follows changes documentation only, with identical engine code.


## 8.0: Sea Change

8.0 moves to the SFNNv20 network `nn-f12a5c2e781c` and the evaluation formula of Stockfish development build `dev-20261213-84eda064`, which drops optimism from the search; otherwise the search is 7.0's. Bench signature: `1427151`. Bundled and external loading match the 2,259 reference positions exactly. The x86-64 AVX2 and VNNI code and Linux huge pages, added before the network change, leave the bench signature unchanged.

A 40-game check of the new network against the previous one, at 1+0.01, Hash 16 MiB, one thread, ten balanced openings with colours swapped, scored 18.5/40 (1 W / 4 L / 35 D), all games ending normally.

Local formatting, strict linting and the release test suite pass on `1dbc48d`, with and without the bundled book, as do the WDL fitting tool's tests, full perft, all 960 Chess960 starting positions and a UCI smoke test. The Syzygy reference test was not run, as no local tables were available. CI passed on Linux, Windows and macOS for `1dbc48d`. The release preparation that follows changes the version, documentation and figures only, with identical engine code.

### WDL validation

The release games against full-strength Stockfish and Mai v3 give 529 sparse evaluations from 40 games at stride 4. Holding out whole opening groups as before, a training-only fit (A = 252, B = 74, 32 games) raised log loss on the 8 held-out games from 0.354 to 0.399 against the existing A = 152, B = 48. Over all 40 games the existing model's log loss is 0.357, against 0.462 for the original A = 714, B = 290. No refit was made. WDL remains approximate, fitted to 7.0's network at 1+0.01, and not calibrated for arbitrary `EvalFile` weights.

### Release comparisons

Revision `1dbc48d`, 1+0.01, Hash 16 MiB, one thread, books off, concurrency 2, balanced paired openings (the Chess960 opening set for that match). Each batch contained 20 games.

| Opponent | Games | Wins | Losses | Draws | Points |
|---|---|---|---|---|---|
| Stockfish 19, full strength | 20 | 3 | 2 | 15 | 10.5 |
| Stockfish 19, UCI_Elo 2800, Chess960 | 20 | 20 | 0 | 0 | 20 |
| Mai v3, network by path, Hash 16 | 20 | 4 | 0 | 16 | 12 |
| Morstilia 7.0.0, BookEnabled=false | 20 | 20 | 0 | 0 | 20 |

All 80 release games ended normally, with no crashes, illegal moves or time forfeits. Both Chess960 and Morstilia matches ended entirely in checkmate. The engine reports version 7.0.0 in these games because the version bump follows them. These are small regression comparisons, not measured Elo gains. `UCI_Elo` budgets were not rechecked with the new network, and no ladder rating is claimed.

Evidence labels (PGNs are kept outside the repository):

- `20261216-225450-1dbc48d-vs-SF19-full-v8release-1_0.01`
- `20261216-225539-1dbc48d-vs-SF19-960-elo2800-v8release-1_0.01`
- `20261216-225624-1dbc48d-vs-MaiV3-h16-v8release-1_0.01`
- `20261216-225712-1dbc48d-vs-Morstilia-7-v8release-1_0.01`
