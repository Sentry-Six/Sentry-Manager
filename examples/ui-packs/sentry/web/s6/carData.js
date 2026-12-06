// The vehicle form's "Car data" block. Car data comes only from a Screenmate
// CAN Bridge, which is set up in the Nerd panel; while its uploads are off the
// form shows nothing about CAN at all.
export function carDataBlock(can, vehicleId) {
  if (!can?.enabled) return { show: false, status: '' };
  const keys = Object.entries(can.map || {}).filter(([, id]) => id && id === vehicleId).length;
  const status = !vehicleId
    ? 'CAN Bridge uploads are on. Link a CAN Bridge to this car in the Nerd panel after saving.'
    : keys
      ? `Linked to ${keys === 1 ? 'a CAN Bridge' : `${keys} CAN Bridges`}.`
      : 'No CAN Bridge is linked to this car yet. Link one in the Nerd panel.';
  return { show: true, status };
}
