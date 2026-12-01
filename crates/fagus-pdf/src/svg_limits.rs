//! Limits on what an SVG document can make the SVG parser (usvg, roxmltree) and renderer (resvg,
//! krilla-svg) do, checked before the document reaches them. usvg itself refuses documents of
//! more than a million elements (also those that `<use>` copies), but inflates SVGZ without a
//! limit, expands internal XML entities to as much text as they reference, and keeps the result
//! of every primitive of a filter until the filter ends.

use std::io::Read as _;

/// The most data an SVGZ document inflates to (as much as an SVG image may take uncompressed).
pub(crate) const MAX_INFLATED: usize = 128 << 20;

/// The most text that the internal entities of an SVG add where they are referenced: the
/// namespace entities of illustration programs take a few kilobytes.
pub(crate) const MAX_ENTITY_TEXT: usize = 16 << 20;

/// The most primitives of one `<filter>`. resvg keeps the image of every primitive (as large as
/// the filter's region) until the last one; real filters have a few dozen at most.
pub(crate) const MAX_PRIMITIVES: usize = 64;

/// The data of an SVGZ document (gzip-compressed SVG), unless it inflates to more than
/// [`MAX_INFLATED`] or is not gzip.
pub(crate) fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut inflated = Vec::new();
    flate2::read::GzDecoder::new(data)
        .take(MAX_INFLATED as u64 + 1)
        .read_to_end(&mut inflated)
        .ok()?;
    (inflated.len() <= MAX_INFLATED).then_some(inflated)
}

/// Whether an SVG document (not compressed) stays within the limits of its entities and filters.
pub(crate) fn acceptable(data: &[u8]) -> bool {
    let text = String::from_utf8_lossy(data);
    entities_within(&text) && primitives_within(&text)
}

/// Whether the internal entities of a document add at most [`MAX_ENTITY_TEXT`] where they are
/// referenced (counting every reference, also those in other entities), and none holds markup:
/// elements from entities would escape the count of [`primitives_within`].
fn entities_within(text: &str) -> bool {
    if !text.contains("<!ENTITY") {
        return true;
    }
    let mut values: rustc_hash::FxHashMap<&str, &str> = rustc_hash::FxHashMap::default();
    for declaration in text.split("<!ENTITY").skip(1) {
        let declaration = declaration.trim_start();
        // Parameter entities only serve the DTD.
        if declaration.starts_with('%') {
            continue;
        }
        let Some(name_end) = declaration.find(char::is_whitespace) else {
            continue;
        };
        let (name, rest) = declaration.split_at(name_end);
        let rest = rest.trim_start();
        // External entities (SYSTEM, PUBLIC) are not read.
        let Some(quote) = rest.chars().next().filter(|quote| matches!(quote, '"' | '\'')) else {
            continue;
        };
        let value = rest[1..].split(quote).next().unwrap_or_default();
        if value.contains('<') {
            return false;
        }
        // The first declaration of a name holds, as in XML.
        values.entry(name).or_insert(value);
    }
    let mut sizes = rustc_hash::FxHashMap::default();
    let added = references(text, &values)
        .map(|name| expanded(name, &values, &mut sizes, 0))
        .fold(0usize, usize::saturating_add);
    added <= MAX_ENTITY_TEXT
}

/// The names of the declared entities that `text` references, once per reference.
fn references<'t, 'v>(
    text: &'t str,
    values: &'v rustc_hash::FxHashMap<&str, &str>,
) -> impl Iterator<Item = &'t str> + use<'t, 'v> {
    text.split('&').skip(1).filter_map(|after| {
        let name = &after[..after.find(';')?];
        values.contains_key(name).then_some(name)
    })
}

/// The length of the text an entity expands to, with the entities it references expanded.
fn expanded<'a>(
    name: &'a str,
    values: &rustc_hash::FxHashMap<&'a str, &'a str>,
    sizes: &mut rustc_hash::FxHashMap<&'a str, usize>,
    depth: usize,
) -> usize {
    if let Some(&size) = sizes.get(name) {
        return size;
    }
    // Deeper nesting (and a cycle) is an error to the parser anyway.
    if depth > 16 {
        return usize::MAX;
    }
    let value = values[name];
    let size = references(value, values)
        .map(|inner| expanded(inner, values, sizes, depth + 1))
        .fold(value.len(), usize::saturating_add);
    sizes.insert(name, size);
    size
}

/// Whether every `<filter>` of a document has at most [`MAX_PRIMITIVES`] primitives (the
/// elements of light sources, transfer functions and merge nodes inside primitives not counted).
fn primitives_within(text: &str) -> bool {
    text.split("<filter").skip(1).all(|filter| {
        let filter = filter.split("</filter").next().unwrap_or_default();
        let primitives = filter
            .split("<fe")
            .skip(1)
            .filter(|element| {
                !["Func", "MergeNode", "DistantLight", "PointLight", "SpotLight"]
                    .iter()
                    .any(|part| element.starts_with(part))
            })
            .count();
        primitives <= MAX_PRIMITIVES
    })
}

/// The most work the filters of an SVG drawn once may give resvg (see [`FilterWork`]): about a
/// third of a second in a release build, as long as a dilation by a CSS pixel of an SVG across a
/// page takes. resvg's `feMorphology` takes the extremes of all pixels in a window around each
/// pixel, whose side grows with the scale the filter is drawn at, so its time grows with the
/// fourth power of that scale: a dilation by a unit of an SVG of a `viewBox` of 100 units drawn
/// across a page took 14 seconds, which the time limit cannot interrupt.
pub(crate) const MAX_FILTER_WORK: f64 = 3e8;

/// What the filters of an SVG make resvg do, as the pixels each primitive visits: one per pixel
/// of the filter's region (the most and the slowest primitives take about 20 to 300 ns a pixel,
/// and the pixels are limited), and for `feMorphology` and `feConvolveMatrix` one per pixel of
/// the window or kernel around each pixel (about a nanosecond each).
#[derive(Debug)]
pub(crate) struct FilterWork(Vec<FilterCost>);

/// A filter of an SVG as far as its work goes.
#[derive(Debug)]
struct FilterCost {
    /// The size of its region, in units of the root's user space (as drawn by what it filters).
    width: f32,
    height: f32,
    /// The units of the root's user space that a unit of its own takes, the largest way.
    factor: f32,
    /// Its primitives.
    primitives: Vec<PrimitiveCost>,
}

/// What a primitive does for each pixel of its filter's region.
#[derive(Debug)]
enum PrimitiveCost {
    /// Visits this many pixels.
    Pixels(f32),
    /// Visits the pixels of a window this far out across and down, in units of the user space of
    /// the filter (`feMorphology`: twice the radius each way, rounded up to whole pixels).
    Window(f32, f32),
}

impl FilterWork {
    /// The filters of `tree`, of the groups in it and of the documents, masks and patterns it
    /// draws.
    pub(crate) fn of(tree: &usvg::Tree) -> Self {
        let mut filters = Vec::new();
        if !tree.filters().is_empty() {
            walk(tree.root(), 1.0, &mut filters);
        }
        Self(filters)
    }

    /// Whether the SVG has no filters.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The work of the filters where a unit of the root's user space takes `scale` pixels, and a
    /// filter's region `most` (its width and height, at that scale) at most: resvg cuts the
    /// regions to five times the size of what it draws into, krilla-svg draws one of more than
    /// 5000 pixels a side at a lower scale.
    pub(crate) fn at(&self, scale: f32, most: (f32, f32)) -> f64 {
        let scale = f64::from(scale);
        self.0
            .iter()
            .map(|filter| {
                let side = |length: f32, most: f32| {
                    (f64::from(length) * scale)
                        .ceil()
                        .clamp(1.0, f64::from(most).max(1.0))
                };
                let (width, height) = (side(filter.width, most.0), side(filter.height, most.1));
                let factor = f64::from(filter.factor) * scale;
                let window = |radius: f32, side: f64| ((f64::from(radius) * factor).ceil() * 2.0).min(side);
                let per_pixel: f64 = filter
                    .primitives
                    .iter()
                    .map(|primitive| match *primitive {
                        PrimitiveCost::Pixels(pixels) => f64::from(pixels),
                        PrimitiveCost::Window(x, y) => 1.0 + window(x, width) * window(y, height),
                    })
                    .sum();
                width * height * per_pixel
            })
            .sum()
    }

    /// The largest scale up to `scale` (in pixels a unit of the root's user space) at which the
    /// work stays within [`MAX_FILTER_WORK`], with regions of at most `most(scale)` pixels (see
    /// [`FilterWork::at`]). As little as a millionth of `scale` where even that is too much.
    pub(crate) fn scale(&self, scale: f32, most: impl Fn(f32) -> (f32, f32)) -> f32 {
        if !(scale > 0.0 && scale.is_finite()) || self.at(scale, most(scale)) <= MAX_FILTER_WORK {
            return scale;
        }
        // The work grows with the scale: halving the range between what fits and what does not,
        // in steps of the ratio between them.
        let (mut low, mut high) = (scale * 1e-6, scale);
        if self.at(low, most(low)) > MAX_FILTER_WORK {
            return low;
        }
        for _ in 0..24 {
            let middle = (low * high).sqrt();
            if self.at(middle, most(middle)) <= MAX_FILTER_WORK {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }
}

/// Adds the filters of `group` and what it holds to `filters`, where a unit of the user space of
/// `group`'s document takes `outer` units of the root's.
fn walk(group: &usvg::Group, outer: f32, filters: &mut Vec<FilterCost>) {
    let scale = |transform: usvg::Transform| {
        libm::hypotf(transform.sx, transform.ky).max(libm::hypotf(transform.kx, transform.sy))
    };
    let transform = group.abs_transform();
    let factor = outer * scale(transform);
    for filter in group.filters() {
        // The region as it lies in the root's user space, also where it is turned.
        let Some(region) = filter.rect().transform(transform) else {
            continue;
        };
        let primitives = filter
            .primitives()
            .iter()
            .map(|primitive| match primitive.kind() {
                usvg::filter::Kind::Morphology(morphology) => {
                    PrimitiveCost::Window(morphology.radius_x().get(), morphology.radius_y().get())
                }
                usvg::filter::Kind::ConvolveMatrix(convolve) => PrimitiveCost::Pixels(
                    1.0 + (convolve.matrix().columns() as f32) * (convolve.matrix().rows() as f32) * 2.0,
                ),
                _ => PrimitiveCost::Pixels(1.0),
            })
            .collect();
        filters.push(FilterCost {
            width: region.width() * outer,
            height: region.height() * outer,
            factor,
            primitives,
        });
    }
    for node in group.children() {
        let own = outer * scale(node.abs_transform());
        match node {
            usvg::Node::Group(child) => walk(child, outer, filters),
            // A document of its own, scaled to the image's size.
            usvg::Node::Image(image) => {
                if let usvg::ImageKind::SVG(tree) = image.kind()
                    && !tree.filters().is_empty()
                {
                    let size = tree.size();
                    let fit =
                        (image.size().width() / size.width()).max(image.size().height() / size.height());
                    walk(tree.root(), own * fit, filters);
                }
                continue;
            }
            usvg::Node::Path(_) | usvg::Node::Text(_) => {}
        }
        // Masks, clip paths, patterns, the elements of `feImage` and the glyphs of text, in the
        // user space of the node.
        node.subroots(|root| walk(root, own, filters));
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::Write as _;

    use super::*;

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(data).expect("compressed");
        encoder.finish().expect("compressed")
    }

    #[test]
    fn inflates_up_to_the_limit() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
        assert_eq!(inflate(&gzip(svg)).as_deref(), Some(&svg[..]));
        // About 130 KiB that inflate to more than the limit.
        let bomb = gzip(&vec![b' '; MAX_INFLATED + 1]);
        assert!(bomb.len() < 1 << 20);
        assert_eq!(inflate(&bomb), None);
        assert_eq!(inflate(b"<svg/>"), None, "not gzip");
    }

    #[test]
    fn counts_what_entities_expand_to() {
        // The namespace entities of Illustrator.
        let illustrator = r#"<!DOCTYPE svg [<!ENTITY ns_svg "http://www.w3.org/2000/svg"><!ENTITY ns_xlink "http://www.w3.org/1999/xlink">]><svg xmlns="&ns_svg;" xmlns:xlink="&ns_xlink;"/>"#;
        assert!(entities_within(illustrator));
        // Ten levels of ten references: 10^10 bytes from a few hundred.
        let mut laughs = String::from(r#"<!DOCTYPE svg [<!ENTITY l0 "lol">"#);
        for level in 1..10 {
            let previous = format!("&l{};", level - 1).repeat(10);
            write!(laughs, r#"<!ENTITY l{level} "{previous}">"#).expect("written");
        }
        laughs.push_str(r#"]><svg xmlns="http://www.w3.org/2000/svg"><text>&l9;</text></svg>"#);
        assert!(laughs.len() < 1000);
        assert!(!entities_within(&laughs));
        // Many references of one flat entity add up as well.
        let flat = format!(
            r#"<!DOCTYPE svg [<!ENTITY e "{}">]><svg><text>{}</text></svg>"#,
            "x".repeat(4096),
            "&e;".repeat(5000)
        );
        assert!(!entities_within(&flat));
        // A cycle is refused.
        let cycle = r#"<!DOCTYPE svg [<!ENTITY a "&b;"><!ENTITY b "&a;">]><svg><text>&a;</text></svg>"#;
        assert!(!entities_within(cycle));
        // Entities with markup are refused.
        let markup = r#"<!DOCTYPE svg [<!ENTITY f "<feFlood/>">]><svg><filter id="f">&f;</filter></svg>"#;
        assert!(!entities_within(markup));
    }

    #[test]
    fn counts_the_primitives_of_each_filter() {
        let filter = |primitives: usize| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg"><filter id="f">{}<feComponentTransfer><feFuncR type="identity"/><feFuncG type="identity"/></feComponentTransfer><feMerge><feMergeNode/><feMergeNode/></feMerge></filter><filter id="g"><feFlood/></filter></svg>"#,
                "<feFlood/>".repeat(primitives)
            )
        };
        assert!(primitives_within(&filter(MAX_PRIMITIVES - 2)));
        assert!(!primitives_within(&filter(MAX_PRIMITIVES - 1)));
        assert!(!primitives_within(&filter(1000)));
    }

    /// The work of the filters of an SVG of a `viewBox` of 100 units drawn `width` CSS pixels
    /// wide, as krilla-svg draws them (four pixels a point), and the scale at which they fit.
    fn filter_work(primitives: &str, width: f32) -> (f64, f32, f32) {
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'>\
             <filter id='f' x='-10%' y='-10%' width='120%' height='120%'>{primitives}</filter>\
             <g filter='url(#f)' transform='rotate(11 50 50) scale(0.9)'><rect width='100' height='100'/></g></svg>"
        );
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).expect("parsed");
        let work = FilterWork::of(&tree);
        let scale = width / 100.0 * 0.75 * 4.0;
        let most = |_| (5000.0, 5000.0);
        let fitting = work.scale(scale, most);
        (work.at(scale, most(scale)), scale, fitting)
    }

    #[test]
    fn draws_filters_that_take_long_at_a_lower_scale() {
        // As the fuzz target `svg` found it: a dilation by a unit of an SVG across a page, which
        // took ten seconds in a release build, twice.
        let dilation = "<feMorphology operator='dilate' radius='1'/>";
        let (work, scale, fitting) = filter_work(dilation, 700.0);
        assert!(work > 20.0 * MAX_FILTER_WORK, "{work}");
        assert!(fitting < scale * 0.6, "{fitting} of {scale}");
        let tree = usvg::Tree::from_str(
            &format!(
                "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'><filter id='f'>{dilation}</filter>\
                 <rect width='100' height='100' filter='url(#f)'/></svg>"
            ),
            &usvg::Options::default(),
        )
        .expect("parsed");
        let work = FilterWork::of(&tree);
        let fitting = work.scale(scale, |_| (5000.0, 5000.0));
        assert!(work.at(fitting, (5000.0, 5000.0)) <= MAX_FILTER_WORK);
        assert!(work.at(fitting * 1.01, (5000.0, 5000.0)) > MAX_FILTER_WORK);
        // A kernel of a hundred by a hundred.
        let kernel = format!(
            "<feConvolveMatrix order='100' kernelMatrix='{}'/>",
            "1 ".repeat(10_000)
        );
        let (_, scale, fitting) = filter_work(&kernel, 300.0);
        assert!(fitting < scale * 0.2, "{fitting} of {scale}");
        // A radius of a billion units, whose window is all of the region: as few pixels as it
        // takes.
        let (_, scale, fitting) = filter_work("<feMorphology radius='1e9'/>", 700.0);
        assert!(fitting > 0.0 && fitting < scale * 0.1, "{fitting} of {scale}");
    }

    #[test]
    fn draws_common_filters_at_their_scale() {
        for (primitives, width) in [
            ("<feGaussianBlur stdDeviation='0.5'/>", 700.0),
            ("<feGaussianBlur stdDeviation='5'/>", 700.0),
            ("<feDropShadow dx='1' dy='1' stdDeviation='1'/>", 700.0),
            (
                "<feGaussianBlur in='SourceAlpha' stdDeviation='2'/><feOffset dx='2' dy='2' result='o'/>\
                 <feFlood flood-color='black' flood-opacity='0.5'/><feComposite in2='o' operator='in'/>\
                 <feMerge><feMergeNode/><feMergeNode in='SourceGraphic'/></feMerge>",
                700.0,
            ),
            ("<feTurbulence baseFrequency='0.05' numOctaves='4'/>", 700.0),
            (
                "<feConvolveMatrix order='3' kernelMatrix='0 -1 0 -1 5 -1 0 -1 0'/>",
                700.0,
            ),
            // A dilation by a CSS pixel of an icon and of a picture.
            ("<feMorphology operator='dilate' radius='1'/>", 100.0),
            ("<feMorphology operator='dilate' radius='0.3'/>", 300.0),
            ("<feMorphology operator='dilate' radius='0.14'/>", 700.0),
        ] {
            let (work, scale, fitting) = filter_work(primitives, width);
            assert_eq!(fitting, scale, "{primitives} at {width}: {work}");
        }
    }
}
