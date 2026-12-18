//! An agent's face: a background, a head, two eyes and a mouth, drawn from a hash of the
//! terminal's name or address, so the same agent always has the same face. Nothing is stored and
//! nothing is fetched; the sidebar draws it (`sidebar::avatar`).

use crate::theme::FACE_COLORS;

/// What a face is made of; `bg` indexes the theme's face colors (`Chrome::faces`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Face {
    pub bg: usize,
    pub head: Head,
    pub eyes: Eyes,
    pub mouth: Mouth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Head {
    Circle,
    /// A square, its corners barely rounded.
    Square,
    /// A triangle pointing up.
    Triangle,
    /// A square standing on a corner.
    Diamond,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Eyes {
    Dots,
    Dashes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mouth {
    Smile,
    Flat,
    /// A small o.
    O,
}

const HEADS: [Head; 4] = [Head::Circle, Head::Square, Head::Triangle, Head::Diamond];
const EYES: [Eyes; 2] = [Eyes::Dots, Eyes::Dashes];
const MOUTHS: [Mouth; 3] = [Mouth::Smile, Mouth::Flat, Mouth::O];

/// The face for `seed`: FNV-1a over its bytes, then a small xorshift picks each part in turn.
pub(crate) fn face_of(seed: &str) -> Face {
    let hash = seed.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    });
    // Xorshift never leaves zero.
    let mut state = hash.max(1);
    let mut pick = |n: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % n
    };
    Face {
        bg: pick(FACE_COLORS),
        head: HEADS[pick(HEADS.len())],
        eyes: EYES[pick(EYES.len())],
        mouth: MOUTHS[pick(MOUTHS.len())],
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// A face is the same on every launch: this pins one to its parts, so a change to the hash
    /// or to the picks' order shows here.
    #[test]
    fn a_seed_keeps_its_face_across_relaunches() {
        assert_eq!(
            face_of("reviewer"),
            Face {
                bg: 9,
                head: Head::Square,
                eyes: Eyes::Dashes,
                mouth: Mouth::Flat,
            }
        );
    }

    #[test]
    fn the_same_seed_gives_the_same_face() {
        assert_eq!(face_of("reviewer"), face_of("reviewer"));
        assert_eq!(face_of("t12"), face_of("t12"));
        let faces: HashSet<_> = ["reviewer", "tester", "builder", "docs", "t5c"]
            .into_iter()
            .map(|s| format!("{:?}", face_of(s)))
            .collect();
        assert!(faces.len() > 1, "different seeds, different faces");
    }

    #[test]
    fn faces_vary() {
        let faces: Vec<Face> = (1..=50).map(|i| face_of(&format!("t{i}"))).collect();
        for head in HEADS {
            assert!(faces.iter().any(|f| f.head == head), "{head:?}");
        }
        for eyes in EYES {
            assert!(faces.iter().any(|f| f.eyes == eyes), "{eyes:?}");
        }
        for mouth in MOUTHS {
            assert!(faces.iter().any(|f| f.mouth == mouth), "{mouth:?}");
        }
        let backgrounds: HashSet<usize> = faces.iter().map(|f| f.bg).collect();
        assert!(backgrounds.len() >= 8, "{backgrounds:?}");
        assert!(faces.iter().all(|f| f.bg < FACE_COLORS));
    }
}
