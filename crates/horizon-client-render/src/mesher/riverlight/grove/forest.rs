//! Section-local tree ownership (Angais ce76e9c, Forest and OakLimbs).
//! Roots and leaf hosts can lie outside the mesher's two-block padding.
//! Read the immutable 3x3 snapshot and discard the cache with this mesh job.
use super::super::Chunk;
use super::{IVec3, Kind, NEIGHBORS, Species, Tree};

const REACH: i32 = 6;
const WIDTH: usize = 16 + 2 * REACH as usize;
const MAX_LOGS: i32 = 12;
const LIMIT: usize = 128;

#[derive(Clone, Copy)]
pub(super) struct Host {
    pub root: IVec3,
    pub tree: Tree,
    compound: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Link {
    pub position: IVec3,
    pub distance: u8,
    parent: usize,
    pub terminal: bool,
}

struct Cached {
    host: Host,
    links: Option<Vec<Link>>,
}

pub(in crate::mesher::riverlight) struct Forest<'a> {
    region: &'a [[Option<&'a Chunk>; 3]; 3],
    origin: IVec3,
    hidden: &'a [bool],
    columns: Vec<u16>,
    trees: Vec<Cached>,
}

impl Kind {
    pub(super) fn oak(self) -> bool {
        matches!(
            self,
            Self::OakLimb { .. }
                | Self::Stem {
                    species: Species::Oak,
                    ..
                }
        )
    }
}

impl<'a> Forest<'a> {
    pub(in crate::mesher::riverlight) fn new(
        region: &'a [[Option<&'a Chunk>; 3]; 3],
        hidden: &'a [bool],
    ) -> Self {
        let origin = region[1][1].map_or(IVec3::ZERO, |c| IVec3::new(c.x * 16, 0, c.z * 16));
        Self {
            region,
            origin,
            hidden,
            columns: Vec::new(),
            trees: Vec::new(),
        }
    }

    pub(super) fn at(&self, kinds: &[Kind], p: IVec3) -> Kind {
        let d = p - self.origin;
        let chunk = self
            .region
            .get(((d.z >> 4) + 1) as usize)
            .and_then(|row| row.get(((d.x >> 4) + 1) as usize))
            .copied()
            .flatten();
        let Some(chunk) = chunk else {
            return Kind::Fixed;
        };
        let id = chunk.get(p.x, p.y, p.z) as usize;
        if self.hidden.get(id) == Some(&true) {
            return Kind::Fixed;
        }
        kinds.get(id).copied().unwrap_or(Kind::Fixed)
    }

    pub(super) fn begin(&mut self, base_y: i32) {
        // An arm can ask about the next section's leaves before any of
        // this section's blocks. Keep the search interval independent
        // of the order in which the mesher encounters the crown.
        self.origin.y = base_y;
    }

    fn discover(&self, kinds: &[Kind], p: IVec3) -> Option<Host> {
        let mut point = p;
        let y0 = self.origin.y;
        point.y = y0 - 4;
        while point.y < y0 + 20 {
            let stem = self.at(kinds, point);
            let Kind::Stem { species, .. } = stem else {
                point.y += 1;
                continue;
            };
            let mut root = point;
            while root.y > point.y - MAX_LOGS && self.at(kinds, root - IVec3::Y) == stem {
                root.y -= 1;
            }
            point.y += 1;
            while point.y <= root.y + MAX_LOGS && self.at(kinds, point) == stem {
                point.y += 1;
            }
            let height = point.y - root.y;
            let leaves = Kind::Leaves(species);
            if !(4..=MAX_LOGS).contains(&height)
                || !self.at(kinds, root - IVec3::Y).ground()
                || self.at(kinds, point) != leaves
            {
                continue;
            }
            let mut crown = 0;
            let mut compound = false;
            let mut embedded = false;
            for h in 0..height {
                for d in NEIGHBORS {
                    let n = self.at(kinds, root + IVec3::Y * h + d);
                    if h >= height - 3 && n == leaves {
                        crown += 1;
                    }
                    if species == Species::Oak && height >= 6 && h >= 2 && n.oak() {
                        compound = true;
                    } else if (n.ground() && h > 1)
                        || matches!(n, Kind::Stem { .. } | Kind::OakLimb { .. } | Kind::Fixed)
                    {
                        embedded = true;
                    }
                }
            }
            if !embedded && crown >= 3 {
                return Some(Host {
                    root,
                    tree: Tree::new(root, 0, height, species),
                    compound,
                });
            }
        }
        None
    }

    // 0 means untested, u16::MAX means no stem. Only discovered trees
    // need storage for a form and any connected off-axis wood.
    fn column(&mut self, kinds: &[Kind], p: IVec3) -> Option<usize> {
        let q = p - self.origin;
        let (x, z) = ((q.x + REACH) as usize, (q.z + REACH) as usize);
        if x >= WIDTH || z >= WIDTH {
            return None;
        }
        if self.columns.is_empty() {
            self.columns.resize(WIDTH * WIDTH, 0);
        }
        let index = x + WIDTH * z;
        match self.columns[index] {
            u16::MAX => None,
            0 => {
                let Some(host) = self.discover(kinds, p) else {
                    self.columns[index] = u16::MAX;
                    return None;
                };
                let id = self.trees.len();
                self.trees.push(Cached { host, links: None });
                self.columns[index] = (id + 1) as u16;
                Some(id)
            }
            id => Some(id as usize - 1),
        }
    }

    pub(super) fn stem(&mut self, kinds: &[Kind], p: IVec3) -> Option<Tree> {
        let index = self.column(kinds, p)?;
        let Host { root, mut tree, .. } = self.trees[index].host;
        tree.level = p.y - root.y;
        (0..tree.height).contains(&tree.level).then_some(tree)
    }

    pub(super) fn host(&mut self, kinds: &[Kind], p: IVec3, species: Species) -> Option<Host> {
        let mut best = None;
        let mut error = i32::MAX;
        let conifer = species == Species::Spruce;
        let reach = if conifer { 3 } else { 2 };
        for dx in -reach..=reach {
            for dz in -reach..=reach {
                let mut cost = dx * dx + dz * dz;
                if cost >= error {
                    continue;
                }
                let Some(index) = self.column(kinds, p + IVec3::new(dx, 0, dz)) else {
                    continue;
                };
                let host = self.trees[index].host;
                if host.tree.species != species {
                    continue;
                }
                let layer = host.root.y + host.tree.height - p.y;
                if conifer {
                    if layer < -2 || layer > host.tree.height || cost > 13 {
                        continue;
                    }
                } else if !(0..=3).contains(&layer)
                    || (layer <= 1 && cost > 2)
                    || (layer == 0 && cost > 1)
                {
                    continue;
                }
                cost += i32::from(layer == 3);
                if cost < error {
                    error = cost;
                    best = Some(host);
                }
            }
        }
        best
    }

    fn bough(&self, kinds: &[Kind], p: IVec3) -> bool {
        if !self.at(kinds, p).oak() {
            return false;
        }
        for d in NEIGHBORS {
            let n = self.at(kinds, p + d);
            if n.ground() || n == Kind::Fixed || matches!(n, Kind::Stem { .. } if !n.oak()) {
                return false;
            }
        }
        // Two planted trees can touch. Never make one a limb of another.
        for depth in 1..=MAX_LOGS + 1 {
            let n = self.at(kinds, p - IVec3::Y * depth);
            if !n.oak() {
                return !n.ground();
            }
        }
        false
    }

    fn links(&self, kinds: &[Kind], host: Host) -> Vec<Link> {
        const SIDE: usize = 2 * REACH as usize + 1;
        let mut visited = [0_u16; SIDE * SIDE];
        let mut queue = Vec::with_capacity(32);
        for y in (2..host.tree.height).rev() {
            queue.push(Link {
                position: host.root + IVec3::Y * y,
                distance: 0,
                parent: 0,
                terminal: true,
            });
        }
        let mut cursor = 0;
        while cursor < queue.len() {
            let parent = queue[cursor];
            let pos = parent.position - host.root;
            for y in pos.y..=(pos.y + 1).min(host.tree.height - 1) {
                for x in pos.x - 1..=pos.x + 1 {
                    for z in pos.z - 1..=pos.z + 1 {
                        if x.abs() > REACH || z.abs() > REACH || x == 0 && z == 0 {
                            continue;
                        }
                        let entry =
                            &mut visited[(x + REACH) as usize + SIDE * (z + REACH) as usize];
                        if *entry & (1 << y) != 0 {
                            continue;
                        }
                        *entry |= 1 << y;
                        let position = host.root + IVec3::new(x, y, z);
                        if !self.bough(kinds, position) {
                            continue;
                        }
                        queue[cursor].terminal = false;
                        queue.push(Link {
                            position,
                            distance: parent.distance + 1,
                            parent: cursor,
                            terminal: true,
                        });
                        if queue.len() >= LIMIT {
                            return queue;
                        }
                    }
                }
            }
            cursor += 1;
        }
        queue
    }

    pub(super) fn limb(&mut self, kinds: &[Kind], p: IVec3) -> Option<(Host, Link, Link)> {
        if self.at(kinds, p - IVec3::Y).ground() {
            return None;
        }
        let foliage = (-1..=1).any(|x| {
            (-1..=1).any(|z| {
                (0..=2)
                    .any(|h| self.at(kinds, p + IVec3::new(x, h, z)) == Kind::Leaves(Species::Oak))
            })
        });
        if !foliage {
            return None;
        }
        let mut best = None;
        let mut cost = i32::MAX;
        for x in -REACH..=REACH {
            for z in -REACH..=REACH {
                if x == 0 && z == 0 {
                    continue;
                }
                let q = p + IVec3::new(x, 0, z);
                if !matches!(
                    self.at(kinds, q),
                    Kind::Stem {
                        species: Species::Oak,
                        ..
                    }
                ) {
                    continue;
                }
                let Some(index) = self.column(kinds, q) else {
                    continue;
                };
                let host = self.trees[index].host;
                if !host.compound || !(2..host.tree.height).contains(&(p.y - host.root.y)) {
                    continue;
                }
                if self.trees[index].links.is_none() {
                    self.trees[index].links = Some(self.links(kinds, host));
                }
                let links = self.trees[index].links.as_deref()?;
                let Some(&link) = links.iter().find(|l| l.position == p) else {
                    continue;
                };
                let score = i32::from(link.distance) * 100 + x * x + z * z;
                if score < cost {
                    cost = score;
                    best = Some((host, links[link.parent], link));
                }
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ColumnLayout;

    const KINDS: [Kind; 7] = [
        Kind::Open,
        Kind::Soil,
        Kind::Stem {
            bark: 10,
            end: 11,
            species: Species::Oak,
        },
        Kind::OakLimb { bark: 10, end: 11 },
        Kind::Leaves(Species::Oak),
        Kind::Stem {
            bark: 12,
            end: 13,
            species: Species::Birch,
        },
        Kind::Leaves(Species::Birch),
    ];

    #[test]
    fn bend_oak_side_logs_follow_the_root_until_the_path_is_cut() {
        // West arm of the 11-log oak at the river bend. Its two
        // ascending steps touch the next log along a single edge.
        let mut chunk = Chunk::with_layout(-35, 2, ColumnLayout::new(48, 48).unwrap());
        chunk.set(-549, 63, 39, 1);
        for y in 64..75 {
            chunk.set(-549, y, 39, 2);
        }
        chunk.set(-549, 75, 39, 4);
        for y in 72..75 {
            chunk.set(-548, y, 39, 4);
        }
        for (x, y) in [(-550, 70), (-551, 71), (-552, 71), (-553, 72), (-554, 72)] {
            chunk.set(x, y, 39, 3);
            chunk.set(x, y + 1, 39, 4);
        }
        let check = |chunk: &Chunk| {
            let mut region = [[None; 3]; 3];
            region[1][1] = Some(chunk);
            let mut forest = Forest::new(&region, &[]);
            forest.begin(64);
            let pos = IVec3::new(-549, 70, 39);
            let trunk = forest.stem(&KINDS, pos).unwrap();
            assert_eq!((trunk.level, trunk.height), (6, 11));
            for d in [IVec3::ZERO, IVec3::Y] {
                assert!(!trunk.square_joint(d, KINDS[2], |p| forest.at(&KINDS, pos + p)));
            }
            forest.limb(&KINDS, IVec3::new(-554, 72, 39))
        };
        let (host, parent, link) = check(&chunk).unwrap();
        assert_eq!(host.root, IVec3::new(-549, 64, 39));
        assert_eq!(parent.position, IVec3::new(-553, 72, 39));
        assert_eq!(link.distance, 5);
        assert!(link.terminal);
        chunk.set(-552, 71, 39, 0);
        assert!(check(&chunk).is_none());
    }

    #[test]
    fn hillside_birch_and_its_crown_agree_across_both_section_faces() {
        // The base is embedded one block into the adjacent hillside.
        // Translate it to a corner where the next chunk owns its crown.
        let layout = ColumnLayout::new(48, 48).unwrap();
        let mut left = Chunk::with_layout(-1, 0, layout);
        let mut right = Chunk::with_layout(0, 0, layout);
        left.set(-1, 59, 8, 1);
        left.set(-2, 60, 8, 1);
        for y in 60..67 {
            left.set(-1, y, 8, 5);
        }
        left.set(-1, 67, 8, 6);
        for y in 64..67 {
            right.set(0, y, 8, 6);
        }
        let mut west = [[None; 3]; 3];
        west[1][1] = Some(&left);
        west[1][2] = Some(&right);
        let mut east = [[None; 3]; 3];
        east[1][0] = Some(&left);
        east[1][1] = Some(&right);
        let mut trunk = Forest::new(&west, &[]);
        let mut foliage = Forest::new(&east, &[]);
        trunk.begin(48);
        foliage.begin(64);
        let root = IVec3::new(-1, 60, 8);
        let leaf = IVec3::new(0, 65, 8);
        let tree = trunk.stem(&KINDS, root).unwrap();
        assert!(tree.square_joint(IVec3::ZERO, KINDS[5], |p| trunk.at(&KINDS, root + p)));
        assert!(!tree.square_joint(IVec3::Y, KINDS[5], |p| trunk.at(&KINDS, root + p)));
        let owner = foliage.host(&KINDS, leaf, Species::Birch).unwrap();
        assert_eq!(owner.root, root);
        assert_eq!(tree.height, 7);
        assert_eq!(tree.crown(leaf - root), owner.tree.crown(leaf - root));
        assert!(tree.crown(leaf - root).y > 6.);
        assert!(foliage.host(&KINDS, leaf, Species::Oak).is_none());
        let mut hidden = Forest::new(&west, &[false, false, false, false, false, false, true]);
        hidden.begin(48);
        assert!(hidden.stem(&KINDS, root).is_none());
    }
}
