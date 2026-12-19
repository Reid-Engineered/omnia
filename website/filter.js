// Steady-state response of the bundled RC low-pass example to a 1 V sine.
// Keep the time window at four cycles so amplitude and phase stay easy to compare.
const slider = document.querySelector('#freq');
const scope = document.querySelector('.scope');

function trace(amplitude, phase) {
  const points = [];
  for (let x = 0; x <= 1200; x += 2) {
    const y = 80 - 66 * amplitude * Math.sin((x - 600) * Math.PI / 150 + phase);
    points.push(x + ',' + y.toFixed(2));
  }
  return 'M' + points.join(' ');
}

function updateFilter() {
  const hz = Math.round(1000 * 10 ** (slider.valueAsNumber / 100));
  const omegaRC = 2 * Math.PI * hz * 1000 * 159.15e-9;
  const gain = 1 / Math.hypot(1, omegaRC);
  const frequency = hz.toLocaleString('en-US') + ' Hz';
  slider.setAttribute('aria-valuetext', frequency);
  document.querySelector('#frequency').value = frequency;
  document.querySelector('#gain').value = (20 * Math.log10(gain)).toFixed(2) + ' dB';
  document.querySelector('#output-wave').setAttribute('d', trace(gain, -Math.atan(omegaRC)));
}

document.querySelector('#input-wave').setAttribute('d', trace(1, 0));
slider.addEventListener('input', updateFilter);
updateFilter();
scope.hidden = false;
