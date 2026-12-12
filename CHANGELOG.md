# Changelog

Releases before 0.3.1 are described in their GitHub releases.

## 0.3.1

* `dvd.write_image(..., ecc=True)` and `udfkit dvd --ecc`: the image is a
  whole number of ECC blocks (its sectors a multiple of 16), the unit a DVD
  is recorded in. The tail of anchor sectors after the data grows by 0 to
  15 sectors; the last anchor stays at N-1 and nothing before the tail
  moves. `dvd.plan_image(src, ecc=True)` gives the same total. Without
  `ecc` the image is as before, as large as genisoimage's.
