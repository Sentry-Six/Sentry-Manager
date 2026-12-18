// The accelerator in percent. Some cars record the pedal as 0-1, others as
// 0-100, and one reading cannot tell which (0.8 is 80% on the first, under 1%
// on the second). So a whole clip decides: a reading above 1 means 0-100,
// and that car is remembered, for its clips with only light touches.

const percentCars = new Set();
// (a full pedal may read a hair over 1 on the 0-1 cars)
const FULL = 1.5;

/** The car a clip is of: its folder, without the parts the car and the archive make. */
export function carOf(path) {
  const dirs = String(path || '').split('/').slice(0, -1);
  const i = dirs.findIndex((d) => /^(TeslaCam|[a-z]+Clips|\d{4}-\d{2}-\d{2}([-_ ].*)?)$/i.test(d));
  return (i < 0 ? dirs : dirs.slice(0, i)).join('/');
}

/** For a clip's pedal readings: a function that gives a reading in percent, 0 to 100. */
export function pedalScale(readings, path) {
  const car = carOf(path);
  let percent = false;
  for (const x of readings) if (x > FULL) { percent = true; break; }
  if (percent) percentCars.add(car);
  // (asked at each reading: another clip of the car may tell it later)
  return (x) => Math.max(0, Math.min(100, (Number(x) || 0) * (percent || percentCars.has(car) ? 1 : 100)));
}
