// A page view never gets an empty or tiny area (pure; views.js applies it).
//
// Some pages divide by their viewport and never stop at 0: the Unity Asset Store's
// `Math.ceil(n / Math.floor(clientWidth / w))` is Infinity at a width of 0 and its loop adds
// buttons until the renderer runs out of memory (about 3.7 GB, "page crashed"). A view that is
// created hidden, or placed while its window has no room (no host window yet, a dock band of
// height 0), used to get 0x0 or 1280x0. Normal sizes (320 px wide and more) were fine.
'use strict';

/** The size a view gets while there is no usable area yet (no layout, an empty one). */
const DEFAULT_PAGE_BOUNDS = Object.freeze({ x: 0, y: 0, width: 1280, height: 800 });
/** The smallest width and height a page is ever laid out at. */
const MIN_PAGE_WIDTH = 320;
const MIN_PAGE_HEIGHT = 200;

const num = (v) => (typeof v === 'number' && Number.isFinite(v) ? Math.round(v) : null);

/** An area with no room at all: none, a zero or negative side, not a number. */
function emptyArea(area) {
  if (!area) return true;
  const w = num(area.width);
  const h = num(area.height);
  return w === null || h === null || w <= 0 || h <= 0;
}

/** An area a page can be laid out at as it is (a good size to remember). */
function usableArea(area) {
  return !emptyArea(area) && num(area.width) >= MIN_PAGE_WIDTH && num(area.height) >= MIN_PAGE_HEIGHT;
}

/**
 * The bounds a page view gets for `area` (the room the window has for pages, or null before the
 * first layout). An empty area keeps the last usable size (`lastGood`, else the default): hidden
 * views keep a real size, so their pages, and agents' screenshots of them, look as they would
 * shown. A small but real area is used with each side raised to the minimum (the page is cut at
 * the window's edge rather than laid out at a size that can loop).
 */
function pageBounds(area, lastGood) {
  if (emptyArea(area)) {
    const base = usableArea(lastGood) ? lastGood : DEFAULT_PAGE_BOUNDS;
    const x = area ? num(area.x) : null;
    const y = area ? num(area.y) : null;
    return { x: x === null ? num(base.x) || 0 : x, y: y === null ? num(base.y) || 0 : y, width: num(base.width), height: num(base.height) };
  }
  return {
    x: num(area.x) || 0,
    y: num(area.y) || 0,
    width: Math.max(num(area.width), MIN_PAGE_WIDTH),
    height: Math.max(num(area.height), MIN_PAGE_HEIGHT),
  };
}

module.exports = { pageBounds, usableArea, emptyArea, DEFAULT_PAGE_BOUNDS, MIN_PAGE_WIDTH, MIN_PAGE_HEIGHT };
