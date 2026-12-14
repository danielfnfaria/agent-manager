//! High-resolution logical pixel-art sprite tables for terminal inline graphics.

use super::{
    HD_LOGICAL_HEIGHT, HD_LOGICAL_WIDTH, HdPx,
    HdPx::{
        Blush as R, Body as B, CrownBright as C, CrownDark as K, CrownRuby as J, Empty as O,
        Eye as E, Glint as G, Horn as H, Light as L, Shade as D, SleepZ as Z, Stripe as S,
        Wing0 as W0, Wing1 as W1, Wing2 as W2, Wing3 as W3,
    },
    MINI_LOGICAL_SIZE,
};

pub(super) type HdGrid = [[HdPx; HD_LOGICAL_WIDTH]; HD_LOGICAL_HEIGHT];
pub(super) type MiniHdGrid = [[HdPx; MINI_LOGICAL_SIZE]; MINI_LOGICAL_SIZE];

/// Base chubby left-facing bee body on a `20x16` logical grid (`x=3..18, y=5..14`).
const fn base_bee_grid() -> HdGrid {
    [
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, S, O, O, O, O, O],
        [O, O, O, O, O, S, L, L, S, S, L, L, S, S, B, S, O, O, O, O],
        [O, O, O, O, S, L, L, L, S, S, L, L, S, S, B, B, S, O, O, O],
        [O, O, O, S, L, G, E, L, S, S, B, B, S, S, B, B, S, O, O, O],
        [O, O, O, S, B, E, E, B, S, S, B, B, S, S, B, B, S, S, S, O],
        [O, O, O, S, B, R, R, B, S, S, B, B, S, S, D, D, S, O, O, O],
        [O, O, O, O, S, B, D, D, S, S, D, D, S, S, D, S, O, O, O, O],
        [O, O, O, O, O, S, D, D, S, S, D, D, S, S, S, O, O, O, O, O],
        [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O, O, O, O, O, O, O, S, O, O, O, S, O, O, O, O, O, O, O, O],
        [O; HD_LOGICAL_WIDTH],
    ]
}

const fn overlay_queen_crown(mut g: HdGrid) -> HdGrid {
    g[2][5] = C;
    g[2][7] = C;
    g[2][9] = C;
    g[3][5] = C;
    g[3][6] = K;
    g[3][7] = J;
    g[3][8] = K;
    g[3][9] = C;
    g[4][5] = K;
    g[4][6] = K;
    g[4][7] = K;
    g[4][8] = K;
    g[4][9] = K;
    g
}

const fn overlay_worker_antennae(mut g: HdGrid) -> HdGrid {
    g[4][6] = S;
    g[3][5] = S;
    g[2][4] = L;
    g[4][9] = S;
    g[3][8] = S;
    g[2][7] = L;
    g
}

const fn overlay_cloud_wing(mut g: HdGrid, frame1: bool) -> HdGrid {
    if !frame1 {
        g[1][11] = W0;
        g[1][12] = W0;
        g[1][13] = W1;
        g[1][14] = W1;
        g[2][10] = W0;
        g[2][11] = W0;
        g[2][12] = W0;
        g[2][13] = W1;
        g[2][14] = W1;
        g[2][15] = W2;
        g[3][10] = W1;
        g[3][11] = W0;
        g[3][12] = W1;
        g[3][13] = W1;
        g[3][14] = W2;
        g[3][15] = W2;
        g[3][16] = W3;
        g[4][10] = W2;
        g[4][11] = W1;
        g[4][12] = W2;
        g[4][13] = W2;
        g[4][14] = W2;
        g[4][15] = W3;
        g[4][16] = W3;
        g[5][11] = W3;
        g[5][12] = W2;
        g[5][13] = W3;
        g[5][14] = W3;
        g[5][15] = W3;
    } else {
        g[2][11] = W0;
        g[2][12] = W0;
        g[2][13] = W1;
        g[2][14] = W1;
        g[2][15] = W2;
        g[3][10] = W0;
        g[3][11] = W0;
        g[3][12] = W0;
        g[3][13] = W1;
        g[3][14] = W1;
        g[3][15] = W2;
        g[3][16] = W3;
        g[4][10] = W1;
        g[4][11] = W1;
        g[4][12] = W2;
        g[4][13] = W2;
        g[4][14] = W2;
        g[4][15] = W3;
        g[4][16] = W3;
        g[5][11] = W2;
        g[5][12] = W2;
        g[5][13] = W3;
        g[5][14] = W3;
        g[5][15] = W3;
        g[5][16] = W3;
        g[6][12] = W3;
        g[6][13] = W3;
        g[6][14] = W3;
    }
    g
}

const fn overlay_tucked_wing(mut g: HdGrid) -> HdGrid {
    g[4][12] = W1;
    g[4][13] = W1;
    g[4][14] = W2;
    g[4][15] = W2;
    g[5][11] = W2;
    g[5][12] = W1;
    g[5][13] = W2;
    g[5][14] = W2;
    g[5][15] = W3;
    g[5][16] = W3;
    g[6][12] = W3;
    g[6][13] = W3;
    g[6][14] = W3;
    g[6][15] = W3;
    g
}

const fn overlay_sleeping_face(mut g: HdGrid, with_z: bool) -> HdGrid {
    // Replace 2x2 open eye with closed `-` horizontal eye (`2x1` dark).
    g[8][5] = L;
    g[8][6] = L;
    g[9][5] = E;
    g[9][6] = E;
    if with_z {
        g[0][0] = Z;
        g[0][1] = Z;
        g[0][2] = Z;
        g[1][2] = Z;
        g[2][1] = Z;
        g[3][0] = Z;
        g[3][1] = Z;
        g[3][2] = Z;
    }
    g
}

pub(super) const HD_QUEEN_WORKING_0: HdGrid =
    overlay_cloud_wing(overlay_queen_crown(base_bee_grid()), false);
pub(super) const HD_QUEEN_WORKING_1: HdGrid =
    overlay_cloud_wing(overlay_queen_crown(base_bee_grid()), true);
pub(super) const HD_QUEEN_WAITING: HdGrid = overlay_sleeping_face(
    overlay_tucked_wing(overlay_queen_crown(base_bee_grid())),
    true,
);
pub(super) const HD_WORKER_WORKING_0: HdGrid =
    overlay_cloud_wing(overlay_worker_antennae(base_bee_grid()), false);
pub(super) const HD_WORKER_WORKING_1: HdGrid =
    overlay_cloud_wing(overlay_worker_antennae(base_bee_grid()), true);
pub(super) const HD_WORKER_WAITING: HdGrid = overlay_sleeping_face(
    overlay_tucked_wing(overlay_worker_antennae(base_bee_grid())),
    true,
);
pub(super) const HD_WORKER_STOPPED: HdGrid = overlay_sleeping_face(
    overlay_tucked_wing(overlay_worker_antennae(base_bee_grid())),
    false,
);

pub(super) const HD_MINI_QUEEN: MiniHdGrid = [
    [O, C, O, C, O, C, O, O],
    [O, K, K, J, K, K, W1, O],
    [O, S, L, L, S, B, W2, O],
    [S, L, G, E, S, B, S, O],
    [S, B, R, B, S, D, S, S],
    [O, S, D, D, S, S, O, O],
    [O, O, S, O, S, O, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_WORKER_WORKING: MiniHdGrid = [
    [O, L, O, L, O, W0, W1, O],
    [O, O, S, O, S, W1, W2, O],
    [O, S, L, L, S, B, S, O],
    [S, L, G, E, S, B, S, O],
    [S, B, R, B, S, D, S, S],
    [O, S, D, D, S, S, O, O],
    [O, O, S, O, S, O, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_WORKER_WORKING_1: MiniHdGrid = [
    [O, L, O, L, O, O, W0, W1],
    [O, O, S, O, S, O, W1, W2],
    [O, S, L, L, S, B, S, O],
    [S, L, G, E, S, B, S, O],
    [S, B, R, B, S, D, S, S],
    [O, S, D, D, S, S, O, O],
    [O, O, S, O, S, O, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_WORKER_WAITING: MiniHdGrid = [
    [Z, Z, Z, O, O, O, O, O],
    [O, Z, O, O, L, O, O, O],
    [Z, Z, Z, O, S, W1, W2, O],
    [O, S, L, L, S, B, S, O],
    [S, L, E, E, S, B, S, O],
    [S, B, R, B, S, D, S, S],
    [O, S, D, D, S, S, O, O],
    [O, O, S, O, S, O, O, O],
];

pub(super) const HD_MINI_WORKER_STOPPED: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, O, L, O, L, O, O, O],
    [O, O, O, S, O, W1, W2, O],
    [O, S, L, L, S, B, S, O],
    [S, L, E, E, S, B, S, O],
    [S, B, R, B, S, D, S, S],
    [O, S, D, D, S, S, O, O],
    [O, O, S, O, S, O, O, O],
];

/// Chubby Octopus head (`x=4..16, y=3..10`) + 5 curled tentacles (`y=11..15, x=2..18`).
const fn base_octopus_grid(pose1: bool) -> HdGrid {
    let head: [[HdPx; HD_LOGICAL_WIDTH]; 11] = [
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O; HD_LOGICAL_WIDTH],
        [O, O, O, O, O, O, O, S, S, S, S, S, S, S, O, O, O, O, O, O],
        [O, O, O, O, O, S, S, L, L, L, B, B, B, B, S, S, O, O, O, O],
        [O, O, O, O, S, L, L, L, B, B, B, B, B, B, B, D, S, O, O, O],
        [O, O, O, O, S, L, L, B, B, B, B, B, B, B, B, D, S, O, O, O],
        [O, O, O, O, S, L, G, E, B, B, B, B, B, G, E, D, S, O, O, O],
        [O, O, O, O, S, B, E, E, B, B, B, B, B, E, E, D, S, O, O, O],
        [O, O, O, O, S, R, R, B, B, B, B, B, B, D, R, R, S, O, O, O],
        [O, O, O, O, O, S, B, B, D, D, D, D, D, D, D, S, O, O, O, O],
    ];
    let tentacles: [[HdPx; HD_LOGICAL_WIDTH]; 5] = if !pose1 {
        [
            [O, O, O, S, B, B, S, B, D, S, B, D, S, B, D, S, B, S, O, O],
            [O, O, S, L, B, S, O, S, D, S, B, D, S, D, S, B, L, S, O, O],
            [O, O, S, B, S, O, S, L, D, S, L, D, S, D, L, S, B, S, O, O],
            [O, O, O, S, O, O, S, B, S, O, S, B, S, O, S, B, S, O, O, O],
            [O, O, O, O, O, O, O, S, O, O, O, S, O, O, O, S, O, O, O, O],
        ]
    } else {
        [
            [O, O, S, L, B, S, O, B, D, S, B, D, S, B, D, O, S, B, L, S],
            [O, O, S, B, S, O, S, D, S, O, B, D, O, S, D, S, O, S, B, S],
            [O, O, O, S, O, O, S, B, L, S, B, L, S, L, B, S, O, O, S, O],
            [O, O, O, O, O, O, O, S, B, S, S, B, S, B, S, O, O, O, O, O],
            [O, O, O, O, O, O, O, O, S, O, O, S, O, S, O, O, O, O, O, O],
        ]
    };
    [
        head[0],
        head[1],
        head[2],
        head[3],
        head[4],
        head[5],
        head[6],
        head[7],
        head[8],
        head[9],
        head[10],
        tentacles[0],
        tentacles[1],
        tentacles[2],
        tentacles[3],
        tentacles[4],
    ]
}

const fn overlay_octopus_crown(mut g: HdGrid) -> HdGrid {
    g[0][8] = C;
    g[0][10] = C;
    g[0][12] = C;
    g[1][8] = C;
    g[1][9] = K;
    g[1][10] = J;
    g[1][11] = K;
    g[1][12] = C;
    g[2][8] = K;
    g[2][9] = K;
    g[2][10] = K;
    g[2][11] = K;
    g[2][12] = K;
    g
}

const fn overlay_octopus_sleeping(mut g: HdGrid, with_z: bool) -> HdGrid {
    // Closed `-` horizontal eyes (2x1 dark).
    g[7][6] = L;
    g[7][7] = B;
    g[8][6] = E;
    g[8][7] = E;
    g[7][13] = B;
    g[7][14] = B;
    g[8][13] = E;
    g[8][14] = E;
    // Tucked compact tentacles.
    g[11] = [O, O, O, O, S, B, B, S, B, D, S, B, D, S, B, S, O, O, O, O];
    g[12] = [O, O, O, O, S, L, S, S, L, D, S, D, L, S, B, S, O, O, O, O];
    g[13] = [O, O, O, O, O, S, O, O, S, S, O, S, S, O, S, O, O, O, O, O];
    g[14] = [O; HD_LOGICAL_WIDTH];
    g[15] = [O; HD_LOGICAL_WIDTH];
    if with_z {
        g[0][0] = Z;
        g[0][1] = Z;
        g[0][2] = Z;
        g[1][2] = Z;
        g[2][1] = Z;
        g[3][0] = Z;
        g[3][1] = Z;
        g[3][2] = Z;
    }
    g
}

pub(super) const HD_OCTOPUS_LEAD_WORKING_0: HdGrid =
    overlay_octopus_crown(base_octopus_grid(false));
pub(super) const HD_OCTOPUS_LEAD_WORKING_1: HdGrid = overlay_octopus_crown(base_octopus_grid(true));
pub(super) const HD_OCTOPUS_LEAD_WAITING: HdGrid =
    overlay_octopus_sleeping(overlay_octopus_crown(base_octopus_grid(false)), true);
pub(super) const HD_OCTOPUS_AGENT_WORKING_0: HdGrid = base_octopus_grid(false);
pub(super) const HD_OCTOPUS_AGENT_WORKING_1: HdGrid = base_octopus_grid(true);
pub(super) const HD_OCTOPUS_AGENT_WAITING: HdGrid =
    overlay_octopus_sleeping(base_octopus_grid(false), true);
pub(super) const HD_OCTOPUS_AGENT_STOPPED: HdGrid =
    overlay_octopus_sleeping(base_octopus_grid(false), false);

pub(super) const HD_MINI_OCTOPUS_LEAD: MiniHdGrid = [
    [O, O, C, O, C, O, C, O],
    [O, O, K, K, J, K, K, O],
    [O, O, S, L, L, B, S, O],
    [O, S, L, G, B, E, D, S],
    [O, S, R, B, B, B, R, S],
    [O, O, S, B, D, D, S, O],
    [O, S, L, S, B, S, L, S],
    [O, S, O, S, O, S, O, O],
];

pub(super) const HD_MINI_OCTOPUS_WORKING: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, O, S, L, L, B, S, O],
    [O, S, L, L, B, B, D, S],
    [O, S, L, G, B, E, D, S],
    [O, S, R, B, B, B, R, S],
    [O, O, S, B, D, D, S, O],
    [O, S, L, S, B, S, L, S],
    [O, S, O, S, O, S, O, O],
];

pub(super) const HD_MINI_OCTOPUS_WORKING_1: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, O, S, L, L, B, S, O],
    [O, S, L, L, B, B, D, S],
    [O, S, L, G, B, E, D, S],
    [O, S, R, B, B, B, R, S],
    [O, O, S, B, D, D, S, O],
    [S, L, S, B, S, L, S, O],
    [S, O, S, O, S, O, S, O],
];

pub(super) const HD_MINI_OCTOPUS_WAITING: MiniHdGrid = [
    [Z, Z, Z, O, O, O, O, O],
    [O, Z, O, S, L, B, S, O],
    [Z, Z, Z, L, B, B, D, S],
    [O, S, L, E, B, E, D, S],
    [O, S, R, B, B, B, R, S],
    [O, O, S, B, D, D, S, O],
    [O, O, S, L, S, L, S, O],
    [O, O, O, S, O, S, O, O],
];

pub(super) const HD_MINI_OCTOPUS_STOPPED: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, O, O, S, L, B, S, O],
    [O, O, S, L, B, B, D, S],
    [O, S, L, E, B, E, D, S],
    [O, S, R, B, B, B, R, S],
    [O, O, S, B, D, D, S, O],
    [O, O, S, L, S, L, S, O],
    [O, O, O, S, O, S, O, O],
];

// Smooth curved 4-point Gemini sparkle (`✦`, 20x16 -> 80x64 RGBA)
// Gradient: L (#ffffff) -> B (#60c5ff) -> D (#4285f4) -> S (#8b5cf6)
pub(super) const HD_GEMINI_WORKING_0: HdGrid = [
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, G, O, O, O, O, S, D, D, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, D, B, B, D, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, D, B, L, L, B, D, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, D, B, L, L, L, L, B, D, O, O, O, O, O, O],
    [O, O, O, O, D, D, B, L, L, L, L, L, L, B, D, D, O, O, O, O],
    [S, S, S, D, B, B, L, L, L, L, L, L, L, L, B, B, D, S, S, S],
    [S, S, S, D, B, B, L, L, L, L, L, L, L, L, B, B, D, S, S, S],
    [O, O, O, O, D, D, B, L, L, L, L, L, L, B, D, D, O, O, O, O],
    [O, O, O, O, O, O, D, B, L, L, L, L, B, D, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, D, B, L, L, B, D, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, D, B, B, D, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, D, D, S, O, O, O, O, G, O, O, O],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
];

pub(super) const HD_GEMINI_WORKING_1: HdGrid = [
    [O, O, O, O, O, O, O, O, O, D, D, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, B, B, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, D, B, B, D, O, O, O, O, G, O, O, O],
    [O, O, O, O, O, O, O, O, B, L, L, B, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, B, L, L, L, L, B, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, B, L, L, L, L, L, L, B, O, O, O, O, O, O],
    [O, O, O, O, B, B, L, L, L, L, L, L, L, L, B, B, O, O, O, O],
    [D, D, B, B, L, L, L, L, L, L, L, L, L, L, L, L, B, B, D, D],
    [D, D, B, B, L, L, L, L, L, L, L, L, L, L, L, L, B, B, D, D],
    [O, O, O, O, B, B, L, L, L, L, L, L, L, L, B, B, O, O, O, O],
    [O, O, O, O, O, O, B, L, L, L, L, L, L, B, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, B, L, L, L, L, B, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, B, L, L, B, O, O, O, O, O, O, O, O],
    [O, O, O, G, O, O, O, O, D, B, B, D, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, B, B, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, D, D, O, O, O, O, O, O, O, O, O],
];

pub(super) const HD_GEMINI_IDLE: HdGrid = [
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, S, S, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, D, D, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, D, B, B, D, S, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, D, B, B, B, B, D, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, D, B, B, L, L, B, B, D, S, S, O, O, O, O],
    [S, S, S, S, D, D, B, B, L, L, L, L, B, B, D, D, S, S, S, S],
    [S, S, S, S, D, D, B, B, L, L, L, L, B, B, D, D, S, S, S, S],
    [O, O, O, O, S, S, D, B, B, L, L, B, B, D, S, S, O, O, O, O],
    [O, O, O, O, O, O, S, D, B, B, B, B, D, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, D, B, B, D, S, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, D, D, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, S, S, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_GEMINI: MiniHdGrid = [
    [O, O, O, S, S, O, O, O],
    [O, O, O, D, D, O, O, O],
    [O, O, D, B, B, D, O, O],
    [S, D, B, L, L, B, D, S],
    [S, D, B, L, L, B, D, S],
    [O, O, D, B, B, D, O, O],
    [O, O, O, D, D, O, O, O],
    [O, O, O, S, S, O, O, O],
];

/// 20x16 HD Chibi Claude Octopus (C-B) corner logo: round cute dome with specular
/// shine, crisp dark outline, rosy cheeks, shiny awake eyes, and stubby tentacles.
pub(super) const HD_CORNER_CLAUDE_WORKING_0: HdGrid = [
    [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
    [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
    [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, S, L, L, L, L, B, B, B, B, B, B, B, B, B, D, S, O, O],
    [O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
    [O, S, L, B, B, G, E, B, B, B, B, B, B, G, E, B, B, D, S, O],
    [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
    [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
    [O, O, S, B, D, S, B, D, S, B, D, S, B, D, S, B, D, S, O, O],
    [O, S, B, D, S, O, S, D, S, O, S, D, S, O, S, D, B, S, O, O],
    [O, S, D, S, O, O, O, S, O, O, O, S, O, O, O, S, D, S, O, O],
    [O, O, S, O, O, O, O, O, O, O, O, O, O, O, O, O, S, O, O, O],
];

pub(super) const HD_CORNER_CLAUDE_WORKING_1: HdGrid = [
    [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
    [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
    [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, S, L, L, L, L, B, B, B, B, B, B, B, B, B, D, S, O, O],
    [O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
    [O, S, L, B, B, G, E, B, B, B, B, B, B, G, E, B, B, D, S, O],
    [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
    [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
    [O, S, B, D, S, B, D, S, B, D, S, B, D, S, B, D, S, O, O, O],
    [O, S, D, S, O, S, D, S, O, S, D, S, O, S, D, B, S, O, O, O],
    [O, O, S, O, O, O, S, O, O, O, S, O, O, O, S, D, S, O, O, O],
    [O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, S, O, O, O, O],
];

/// Sleeping Chibi Claude Octopus (closed serene eyes, tucked tentacles, NO baked-in `z`).
pub(super) const HD_CORNER_CLAUDE_IDLE: HdGrid = [
    [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, L, L, L, L, B, B, B, B, S, S, O, O, O, O],
    [O, O, O, S, L, L, G, G, L, L, L, B, B, B, B, B, S, O, O, O],
    [O, O, S, L, L, G, L, L, L, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, S, L, L, L, L, B, B, B, B, B, B, B, B, B, D, S, O, O],
    [O, S, L, L, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O],
    [O, S, L, B, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O],
    [O, S, L, B, B, E, E, B, B, B, B, B, B, E, E, B, B, D, S, O],
    [O, S, B, B, R, R, B, B, B, B, B, B, B, B, R, R, B, D, S, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, B, D, S, O, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, O, S, D, B, B, B, B, B, B, B, B, B, D, D, S, O, O, O],
    [O, O, O, S, B, D, S, B, D, S, B, D, S, B, D, S, O, O, O, O],
    [O, O, O, O, S, D, S, O, S, D, S, O, S, D, S, O, O, O, O, O],
    [O, O, O, O, O, S, O, O, O, S, O, O, O, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O],
];

/// 20x16 HD Google/Antigravity Pixel Rocket (#06): white/ice-blue hull, Google-blue nose & fins,
/// glowing sky-blue porthole with glint, and animated amber/gold thruster flame.
pub(super) const HD_CORNER_GOOGLE_WORKING_0: HdGrid = [
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, B, B, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, B, B, B, D, S, O, O, O, O, O, O, O],
    [
        O, O, O, O, O, O, S, W0, W0, W0, W0, W0, W2, S, O, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, O, S, W0, W0, W0, W0, W0, W2, S, O, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, W0, S, S, S, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, S, L, G, L, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, S, L, L, L, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, W0, S, S, S, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, S, B, W0, W0, W0, W0, W0, W0, W2, D, B, S, O, O, O, O,
    ],
    [
        O, O, O, S, B, B, W0, W0, W0, W0, W0, W0, W2, D, D, B, S, O, O, O,
    ],
    [O, O, S, B, B, B, D, D, D, D, D, D, D, D, D, B, B, S, O, O],
    [O, O, S, B, S, O, S, S, S, S, S, S, S, S, O, S, B, S, O, O],
    [O, O, O, O, O, O, S, O, J, K, K, J, O, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, K, C, C, K, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, C, C, O, O, O, O, O, O, O, O, O],
];

/// Frame 1: Pixel Rocket lifts 1px with a wider pulsing thruster flare.
pub(super) const HD_CORNER_GOOGLE_WORKING_1: HdGrid = [
    [O, O, O, O, O, O, O, O, S, B, B, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, B, B, B, D, S, O, O, O, O, O, O, O],
    [
        O, O, O, O, O, O, S, W0, W0, W0, W0, W0, W2, S, O, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, O, S, W0, W0, W0, W0, W0, W2, S, O, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, W0, S, S, S, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, S, L, G, L, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, S, L, L, L, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, W0, S, S, S, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, S, B, W0, W0, W0, W0, W0, W0, W2, D, B, S, O, O, O, O,
    ],
    [
        O, O, O, S, B, B, W0, W0, W0, W0, W0, W0, W2, D, D, B, S, O, O, O,
    ],
    [O, O, S, B, B, B, D, D, D, D, D, D, D, D, D, B, B, S, O, O],
    [O, O, S, B, S, O, S, S, S, S, S, S, S, S, O, S, B, S, O, O],
    [O, O, O, O, O, O, O, J, K, C, C, K, J, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, J, C, C, J, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, O, K, K, O, O, O, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Idle Pixel Rocket (calm landed stance, engines off, NO baked-in `z`).
pub(super) const HD_CORNER_GOOGLE_IDLE: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, O, O, O, S, S, O, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O, S, B, B, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, B, B, B, D, S, O, O, O, O, O, O, O],
    [
        O, O, O, O, O, O, S, W0, W0, W0, W0, W0, W2, S, O, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, O, S, W0, W0, W0, W0, W0, W2, S, O, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, W0, S, S, S, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, S, L, G, L, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, S, L, L, L, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, O, S, W0, W0, S, S, S, S, W2, W2, S, O, O, O, O, O,
    ],
    [
        O, O, O, O, S, B, W0, W0, W0, W0, W0, W0, W2, D, B, S, O, O, O, O,
    ],
    [
        O, O, O, S, B, B, W0, W0, W0, W0, W0, W0, W2, D, D, B, S, O, O, O,
    ],
    [O, O, S, B, B, B, D, D, D, D, D, D, D, D, D, B, B, S, O, O],
    [O, O, S, B, S, O, S, S, S, S, S, S, S, S, O, S, B, S, O, O],
    [O, O, O, S, O, O, O, S, D, D, D, D, S, O, O, O, S, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Compact 8x8 HD Mini Pixel Rocket (working frame 0).
pub(super) const HD_MINI_ROCKET_WORKING_0: MiniHdGrid = [
    [O, O, O, B, B, O, O, O],
    [O, O, S, W0, W2, S, O, O],
    [O, O, S, L, G, S, O, O],
    [O, B, S, W0, W2, S, B, O],
    [B, B, D, D, D, D, B, B],
    [O, S, O, J, J, O, S, O],
    [O, O, O, C, C, O, O, O],
    [O, O, O, O, O, O, O, O],
];

/// Compact 8x8 HD Mini Pixel Rocket (working frame 1, pulsing flame).
pub(super) const HD_MINI_ROCKET_WORKING_1: MiniHdGrid = [
    [O, O, O, B, B, O, O, O],
    [O, O, S, W0, W2, S, O, O],
    [O, O, S, L, G, S, O, O],
    [O, B, S, W0, W2, S, B, O],
    [B, B, D, D, D, D, B, B],
    [O, O, J, C, C, J, O, O],
    [O, O, O, K, K, O, O, O],
    [O, O, O, O, O, O, O, O],
];

/// Compact 8x8 HD Mini Pixel Rocket (idle, engines off).
pub(super) const HD_MINI_ROCKET_IDLE: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, O, O, B, B, O, O, O],
    [O, O, S, W0, W2, S, O, O],
    [O, O, S, L, G, S, O, O],
    [O, B, S, W0, W2, S, B, O],
    [B, B, D, D, D, D, B, B],
    [O, S, O, S, S, O, S, O],
    [O, O, O, O, O, O, O, O],
];

/// 20x16 HD compact cute spiky-eared fanged pixel Monster (centered ~10x11 body
/// matching Bee/Octopus visual scale, distinct from the corner Google horned creature).
pub(super) const HD_MONSTER_AGENT_WORKING_0: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O; HD_LOGICAL_WIDTH],
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, O, O, S, O, O, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, S, S, O, S, L, B, S, O, S, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, L, L, L, B, B, B, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, L, G, L, B, B, D, S, O, O, O, O, O, O],
    [O, O, O, O, O, S, L, G, E, B, B, G, E, B, D, S, O, O, O, O],
    [O, O, O, O, O, S, L, E, E, B, B, E, E, B, D, S, O, O, O, O],
    [O, O, O, S, L, B, S, R, B, S, S, B, R, S, B, D, S, O, O, O],
    [O, O, O, O, S, S, B, B, H, B, B, H, B, D, S, S, O, O, O, O],
    [O, O, O, O, O, S, B, L, L, L, L, L, L, D, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, D, L, L, L, L, D, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, B, D, S, S, D, B, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, S, O, O, S, S, O, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Frame 1: compact monster cheers with arms raised up and does a tiny 1px happy hop!
pub(super) const HD_MONSTER_AGENT_WORKING_1: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, O, O, S, O, O, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, S, S, O, S, L, B, S, O, S, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, L, L, L, B, B, B, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, L, G, L, B, B, D, S, O, O, O, O, O, O],
    [O, O, O, S, L, S, L, G, E, B, B, G, E, B, S, D, S, O, O, O],
    [O, O, O, O, S, S, L, E, E, B, B, E, E, B, S, S, O, O, O, O],
    [O, O, O, O, O, S, B, R, B, S, S, B, R, D, S, O, O, O, O, O],
    [O, O, O, O, O, S, B, B, H, B, B, H, B, D, S, O, O, O, O, O],
    [O, O, O, O, O, S, B, L, L, L, L, L, L, D, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, D, L, L, L, L, D, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, B, D, S, S, D, B, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, S, O, O, S, S, O, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
    [O; HD_LOGICAL_WIDTH],
];

/// Resting / stopped compact spiky-eared monster (closed serene eyes, tucked arms, no `z`).
pub(super) const HD_MONSTER_AGENT_STOPPED: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O; HD_LOGICAL_WIDTH],
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, O, O, S, O, O, S, O, O, O, O, O, O, O, O],
    [O, O, O, O, O, S, S, O, S, L, B, S, O, S, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, L, L, L, B, B, B, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, L, G, L, B, B, D, S, O, O, O, O, O, O],
    [O, O, O, O, O, S, L, B, B, B, B, B, B, B, D, S, O, O, O, O],
    [O, O, O, O, O, S, L, E, E, B, B, E, E, B, D, S, O, O, O, O],
    [O, O, O, O, O, S, B, R, B, B, B, B, R, B, D, S, O, O, O, O],
    [O, O, O, O, O, S, B, B, B, S, S, B, B, D, S, O, O, O, O, O],
    [O, O, O, O, O, S, B, L, L, L, L, L, L, D, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, D, L, L, L, L, D, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, S, B, D, S, S, D, B, S, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, S, S, O, O, S, S, O, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

const fn overlay_monster_z(mut g: HdGrid) -> HdGrid {
    g[0][0] = Z;
    g[0][1] = Z;
    g[0][2] = Z;
    g[1][2] = Z;
    g[2][1] = Z;
    g[3][0] = Z;
    g[3][1] = Z;
    g[3][2] = Z;
    g
}

pub(super) const HD_MONSTER_AGENT_WAITING: HdGrid = overlay_monster_z(HD_MONSTER_AGENT_STOPPED);

pub(super) const HD_MINI_MONSTER_WORKING: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, S, O, S, S, O, S, O],
    [O, O, S, L, B, S, O, O],
    [O, S, L, G, E, D, S, O],
    [O, S, R, H, H, R, S, O],
    [O, O, S, L, L, S, O, O],
    [O, O, S, D, D, S, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_MONSTER_WORKING_1: MiniHdGrid = [
    [O, S, O, S, S, O, S, O],
    [O, O, S, L, B, S, O, O],
    [O, S, L, G, E, D, S, O],
    [O, S, R, H, H, R, S, O],
    [O, O, S, L, L, S, O, O],
    [O, O, S, D, D, S, O, O],
    [O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_MONSTER_WAITING: MiniHdGrid = [
    [Z, Z, Z, O, O, O, O, O],
    [O, Z, O, S, S, O, S, O],
    [Z, Z, Z, L, B, S, O, O],
    [O, S, L, E, E, D, S, O],
    [O, S, R, B, B, R, S, O],
    [O, O, S, L, L, S, O, O],
    [O, O, S, D, D, S, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_MONSTER_STOPPED: MiniHdGrid = [
    [O, O, O, O, O, O, O, O],
    [O, S, O, S, S, O, S, O],
    [O, O, S, L, B, S, O, O],
    [O, S, L, E, E, D, S, O],
    [O, S, R, B, B, R, S, O],
    [O, O, S, L, L, S, O, O],
    [O, O, S, D, D, S, O, O],
    [O, O, O, O, O, O, O, O],
];

/// 20x16 HD OpenCode retro terminal (`>_`) corner badge (distinct from the Robot card mascot).
pub(super) const HD_CORNER_OPENCODE_WORKING_0: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, S, S, S, S, S, S, S, S, S, S, S, S, S, S, O, O, O],
    [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, S, L, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
    [O, O, S, B, S, E, E, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, G, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, E, G, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, E, E, G, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, E, G, E, E, E, L, L, L, E, S, D, S, O, O],
    [O, O, S, B, S, E, G, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
    [O, O, O, S, D, D, D, D, D, D, D, D, D, D, D, D, S, O, O, O],
    [O, O, O, O, O, O, O, S, D, D, D, D, S, O, O, O, O, O, O, O],
    [O, O, O, O, O, S, S, B, B, B, B, B, B, S, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Frame 1: glowing cursor block pulses bright white (`G`).
pub(super) const HD_CORNER_OPENCODE_WORKING_1: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, S, S, S, S, S, S, S, S, S, S, S, S, S, S, O, O, O],
    [O, O, S, L, L, B, B, B, B, B, B, B, B, B, B, D, D, S, O, O],
    [O, O, S, L, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
    [O, O, S, B, S, E, E, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, L, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, E, L, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, E, E, L, E, E, G, G, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, E, L, E, E, E, G, G, E, E, S, D, S, O, O],
    [O, O, S, B, S, E, L, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
    [O, O, O, S, D, D, D, D, D, D, D, D, D, D, D, D, S, O, O, O],
    [O, O, O, O, O, O, O, S, D, D, D, D, S, O, O, O, O, O, O, O],
    [O, O, O, O, O, S, S, B, B, B, B, B, B, S, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Idle OpenCode terminal corner badge (calm dim prompt, NO baked-in `z`).
pub(super) const HD_CORNER_OPENCODE_IDLE: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, S, S, S, S, S, S, S, S, S, S, S, S, S, S, O, O, O],
    [O, O, S, B, B, B, B, B, B, B, B, B, B, B, D, D, D, S, O, O],
    [O, O, S, B, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
    [O, O, S, D, S, E, E, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, E, B, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, E, E, B, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, E, E, E, B, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, E, E, B, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, E, B, E, E, E, E, E, E, E, E, S, D, S, O, O],
    [O, O, S, D, S, S, S, S, S, S, S, S, S, S, S, S, D, S, O, O],
    [O, O, O, S, D, D, D, D, D, D, D, D, D, D, D, D, S, O, O, O],
    [O, O, O, O, O, O, O, S, D, D, D, D, S, O, O, O, O, O, O, O],
    [O, O, O, O, O, S, S, D, D, D, D, D, D, S, S, O, O, O, O, O],
    [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Compact 20x16 HD cute pixel Robot (`~10x11` body centered, matching Bee/Octopus/Monster scale).
const fn base_robot_grid(pose1: bool) -> HdGrid {
    if !pose1 {
        [
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
            [O, O, O, O, O, S, L, L, L, B, B, B, B, D, S, O, O, O, O, O],
            [O, O, O, O, S, B, S, E, E, E, E, E, E, S, D, S, O, O, O, O],
            [O, O, O, O, S, B, S, E, G, L, E, G, L, S, D, S, O, O, O, O],
            [O, O, O, O, O, S, B, S, E, E, E, E, S, D, S, O, O, O, O, O],
            [O, O, O, O, O, O, S, S, B, B, B, D, S, S, O, O, O, O, O, O],
            [O, O, O, S, L, S, B, B, L, R, L, B, D, S, D, S, O, O, O, O],
            [O, O, O, O, S, S, B, B, B, B, B, D, D, S, S, O, O, O, O, O],
            [O, O, O, O, O, O, S, D, D, D, D, D, S, O, O, O, O, O, O, O],
            [O, O, O, O, O, O, S, B, S, O, O, S, D, S, O, O, O, O, O, O],
            [O, O, O, O, O, O, O, S, O, O, O, O, S, O, O, O, O, O, O, O],
            [O; HD_LOGICAL_WIDTH],
        ]
    } else {
        [
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
            [O, O, O, O, O, O, S, S, S, S, S, S, S, S, O, O, O, O, O, O],
            [O, O, O, O, O, S, L, L, L, B, B, B, B, D, S, O, O, O, O, O],
            [O, O, O, O, S, B, S, E, E, E, E, E, E, S, D, S, O, O, O, O],
            [O, O, O, O, S, B, S, E, G, L, E, G, L, S, D, S, O, O, O, O],
            [O, O, O, S, L, S, B, S, E, E, E, E, S, D, S, D, S, O, O, O],
            [O, O, O, O, S, S, S, S, B, B, B, D, S, S, S, S, O, O, O, O],
            [O, O, O, O, O, O, S, B, L, R, L, B, D, S, O, O, O, O, O, O],
            [O, O, O, O, O, O, S, B, B, B, B, D, D, S, O, O, O, O, O, O],
            [O, O, O, O, O, O, S, D, D, D, D, D, S, O, O, O, O, O, O, O],
            [O, O, O, O, O, O, S, B, S, O, O, S, D, S, O, O, O, O, O, O],
            [O, O, O, O, O, O, O, S, O, O, O, O, S, O, O, O, O, O, O, O],
            [O; HD_LOGICAL_WIDTH],
            [O; HD_LOGICAL_WIDTH],
        ]
    }
}

const fn overlay_robot_antenna(mut g: HdGrid, hopped: bool) -> HdGrid {
    if !hopped {
        g[2][9] = G;
        g[2][10] = L;
        g[3][9] = S;
        g[3][10] = S;
    } else {
        g[1][9] = G;
        g[1][10] = L;
        g[2][9] = S;
        g[2][10] = S;
    }
    g
}

const fn overlay_robot_crown(mut g: HdGrid, hopped: bool) -> HdGrid {
    let base_y = if hopped { 0 } else { 1 };
    g[base_y][8] = C;
    g[base_y][10] = C;
    g[base_y][12] = C;
    g[base_y + 1][8] = C;
    g[base_y + 1][9] = K;
    g[base_y + 1][10] = J;
    g[base_y + 1][11] = K;
    g[base_y + 1][12] = C;
    g[base_y + 2][8] = K;
    g[base_y + 2][9] = K;
    g[base_y + 2][10] = K;
    g[base_y + 2][11] = K;
    g[base_y + 2][12] = K;
    g
}

const fn overlay_robot_sleeping(mut g: HdGrid, with_z: bool) -> HdGrid {
    // Dim/closed horizontal visor eyes instead of bright white glints.
    g[7][8] = B;
    g[7][9] = B;
    g[7][11] = B;
    g[7][12] = B;
    // Tuck arms inward.
    g[10][3] = O;
    g[10][4] = O;
    g[10][5] = S;
    g[10][14] = S;
    g[10][15] = O;
    g[11][4] = O;
    g[11][5] = S;
    g[11][14] = O;
    if with_z {
        g = overlay_monster_z(g);
    }
    g
}

pub(super) const HD_ROBOT_LEAD_WORKING_0: HdGrid =
    overlay_robot_crown(base_robot_grid(false), false);
pub(super) const HD_ROBOT_LEAD_WORKING_1: HdGrid = overlay_robot_crown(base_robot_grid(true), true);
pub(super) const HD_ROBOT_LEAD_WAITING: HdGrid =
    overlay_robot_sleeping(overlay_robot_crown(base_robot_grid(false), false), true);
pub(super) const HD_ROBOT_AGENT_WORKING_0: HdGrid =
    overlay_robot_antenna(base_robot_grid(false), false);
pub(super) const HD_ROBOT_AGENT_WORKING_1: HdGrid =
    overlay_robot_antenna(base_robot_grid(true), true);
pub(super) const HD_ROBOT_AGENT_WAITING: HdGrid =
    overlay_robot_sleeping(overlay_robot_antenna(base_robot_grid(false), false), true);
pub(super) const HD_ROBOT_AGENT_STOPPED: HdGrid =
    overlay_robot_sleeping(overlay_robot_antenna(base_robot_grid(false), false), false);

pub(super) const HD_MINI_ROBOT_LEAD: MiniHdGrid = [
    [O, O, C, O, C, O, C, O],
    [O, O, K, K, J, K, K, O],
    [O, S, L, L, B, B, S, O],
    [O, S, E, G, E, G, S, O],
    [O, O, S, B, R, D, S, O],
    [O, O, S, B, B, D, S, O],
    [O, O, S, D, O, D, S, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_ROBOT_WORKING: MiniHdGrid = [
    [O, O, O, G, L, O, O, O],
    [O, S, S, S, S, S, S, O],
    [O, S, L, L, B, D, S, O],
    [O, S, E, G, E, G, S, O],
    [S, B, S, B, R, D, S, D],
    [O, O, S, B, B, D, S, O],
    [O, O, S, D, O, D, S, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_ROBOT_WORKING_1: MiniHdGrid = [
    [O, O, O, G, L, O, O, O],
    [O, S, S, S, S, S, S, O],
    [S, B, L, L, B, D, S, D],
    [O, S, E, G, E, G, S, O],
    [O, O, S, B, R, D, S, O],
    [O, O, S, D, O, D, S, O],
    [O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_ROBOT_WAITING: MiniHdGrid = [
    [Z, Z, Z, O, G, O, O, O],
    [O, Z, O, S, S, S, S, O],
    [Z, Z, Z, L, B, D, S, O],
    [O, S, E, B, E, B, S, O],
    [O, O, S, B, R, D, S, O],
    [O, O, S, B, B, D, S, O],
    [O, O, S, D, O, D, S, O],
    [O, O, O, O, O, O, O, O],
];

pub(super) const HD_MINI_ROBOT_STOPPED: MiniHdGrid = [
    [O, O, O, S, S, O, O, O],
    [O, S, S, S, S, S, S, O],
    [O, S, L, B, B, D, S, O],
    [O, S, E, B, E, B, S, O],
    [O, O, S, B, D, D, S, O],
    [O, O, S, D, O, D, S, O],
    [O, O, O, O, O, O, O, O],
    [O, O, O, O, O, O, O, O],
];

/// Working Codex hexagonal blossom corner badge (frame 0).
pub(super) const HD_CORNER_CODEX_WORKING_0: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, S, S, B, B, B, B, S, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, B, L, L, G, G, L, L, B, S, S, O, O, O, O],
    [O, O, O, S, B, L, L, B, S, S, S, S, B, L, L, B, S, O, O, O],
    [O, O, S, B, L, B, S, O, O, S, S, O, O, S, B, L, B, S, O, O],
    [O, O, S, L, B, S, O, S, B, L, L, B, S, O, S, B, L, S, O, O],
    [O, S, B, L, S, O, S, B, S, O, O, S, B, S, O, S, L, B, S, O],
    [O, S, L, B, S, S, B, S, O, O, O, O, S, B, S, S, B, L, S, O],
    [O, S, L, B, S, S, B, S, O, O, O, O, S, B, S, S, B, L, S, O],
    [O, S, B, L, S, O, S, B, S, O, O, S, B, S, O, S, L, B, S, O],
    [O, O, S, L, B, S, O, S, B, L, L, B, S, O, S, B, L, S, O, O],
    [O, O, S, B, D, B, S, O, O, S, S, O, O, S, B, D, B, S, O, O],
    [O, O, O, S, D, B, B, D, S, S, S, S, D, B, B, D, S, O, O, O],
    [O, O, O, O, S, S, D, B, B, L, L, B, B, D, S, S, O, O, O, O],
    [O, O, O, O, O, O, S, S, D, D, D, D, S, S, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Frame 1: glowing inner ring pulses bright highlight (`G`).
pub(super) const HD_CORNER_CODEX_WORKING_1: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, S, S, L, L, L, L, S, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, L, B, B, L, L, B, B, L, S, S, O, O, O, O],
    [O, O, O, S, L, B, B, L, S, S, S, S, L, B, B, L, S, O, O, O],
    [O, O, S, L, B, L, S, O, O, S, S, O, O, S, L, B, L, S, O, O],
    [O, O, S, B, L, S, O, S, L, G, G, L, S, O, S, L, B, S, O, O],
    [O, S, L, B, S, O, S, G, S, O, O, S, G, S, O, S, B, L, S, O],
    [O, S, B, L, S, S, G, S, O, O, O, O, S, G, S, S, L, B, S, O],
    [O, S, B, L, S, S, G, S, O, O, O, O, S, G, S, S, L, B, S, O],
    [O, S, L, B, S, O, S, G, S, O, O, S, G, S, O, S, B, L, S, O],
    [O, O, S, B, L, S, O, S, L, G, G, L, S, O, S, L, B, S, O, O],
    [O, O, S, B, L, B, S, O, O, S, S, O, O, S, B, L, B, S, O, O],
    [O, O, O, S, B, L, L, B, S, S, S, S, B, L, L, B, S, O, O, O],
    [O, O, O, O, S, S, B, L, L, G, G, L, L, B, S, S, O, O, O, O],
    [O, O, O, O, O, O, S, S, B, B, B, B, S, S, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];

/// Idle Codex hexagonal emblem corner badge (calm dim ring).
pub(super) const HD_CORNER_CODEX_IDLE: HdGrid = [
    [O; HD_LOGICAL_WIDTH],
    [O, O, O, O, O, O, S, S, D, D, D, D, S, S, O, O, O, O, O, O],
    [O, O, O, O, S, S, D, B, B, B, B, B, B, D, S, S, O, O, O, O],
    [O, O, O, S, D, B, B, D, S, S, S, S, D, B, B, D, S, O, O, O],
    [O, O, S, D, B, D, S, O, O, S, S, O, O, S, D, B, D, S, O, O],
    [O, O, S, B, D, S, O, S, D, B, B, D, S, O, S, D, B, S, O, O],
    [O, S, D, B, S, O, S, D, S, O, O, S, D, S, O, S, B, D, S, O],
    [O, S, B, D, S, S, D, S, O, O, O, O, S, D, S, S, D, B, S, O],
    [O, S, B, D, S, S, D, S, O, O, O, O, S, D, S, S, D, B, S, O],
    [O, S, D, B, S, O, S, D, S, O, O, S, D, S, O, S, B, D, S, O],
    [O, O, S, B, D, S, O, S, D, B, B, D, S, O, S, D, B, S, O, O],
    [O, O, S, D, D, D, S, O, O, S, S, O, O, S, D, D, D, S, O, O],
    [O, O, O, S, D, D, D, D, S, S, S, S, D, D, D, D, S, O, O, O],
    [O, O, O, O, S, S, D, D, B, B, B, B, D, D, S, S, O, O, O, O],
    [O, O, O, O, O, O, S, S, D, D, D, D, S, S, O, O, O, O, O, O],
    [O; HD_LOGICAL_WIDTH],
];
