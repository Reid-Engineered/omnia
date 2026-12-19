# Omnia website

Open `website/index.html` for a local preview. The page reads the project's brand files,
workspace mockups and example circuits directly from the checkout.

To prepare a static site, run `website/package.sh /tmp/omnia-site` from the repository root
with a new destination directory. Serve only that directory over HTTP or HTTPS. Local
file previews may open circuit files as text instead of downloading them.

The interactive plot uses the ideal sinusoidal response of the bundled RC low-pass
circuit. The horizontal axis always spans four periods. At 100 Hz, 1 kHz and 10 kHz,
the displayed gains should be −0.04 dB, −3.01 dB and −20.04 dB respectively.

The [brand policy](../BRAND.md) applies to the packaged images.
