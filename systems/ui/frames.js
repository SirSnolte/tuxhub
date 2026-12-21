// Whether the page still gets frames. A minimized window under Wayland gets
// none, yet the page does not count as hidden; animations started then only
// end once frames come again, and pile up until then. Tested in
// tests/systems-frames.test.mjs.

"use strict";

const Frames = (() => {
  // `request` asks for one frame (requestAnimationFrame), `now` tells the
  // time in ms. The page is stalled when a frame asked for did not come
  // within `limit` ms.
  function watch({ request, now, limit }) {
    let askedAt = null;
    return {
      stalled() {
        if (askedAt === null) {
          askedAt = now();
          request(() => (askedAt = null));
          return false;
        }
        return now() - askedAt > limit;
      },
    };
  }

  return { watch };
})();
