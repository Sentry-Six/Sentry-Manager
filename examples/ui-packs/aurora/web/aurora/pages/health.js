// Health: checks with what to do, database snapshots, log search and the
// support bundle (web/health.js, the same in every interface).
import { createHealthPage } from '/web/health.js';
import { setVehicle } from '../core.js';

export default {
  title: 'Health',
  kicker: 'Vital signs',
  icon: 'check',
  topics: [],
  async mount(ctx) {
    ctx.body.innerHTML = '<div id="hl-page"></div>';
    const page = createHealthPage(ctx.body.querySelector('#hl-page'), {
      // the day of a clip that will not play, of its own vehicle and with every kind of footage
      openDay(vehicleId, day) {
        setVehicle(vehicleId);
        ctx.go(`#/footage/${encodeURIComponent(day)}?all=1`);
      }
    });
    return { destroy() { page.destroy(); } };
  }
};
