// Health: checks with what to do, database snapshots, log search and the
// support bundle (web/health.js, the same in every interface).
import { createHealthPage } from '/web/health.js';
import { setVehicle, clockPref } from '../core.js';

export default {
  async mount(el, { go }) {
    el.innerHTML = `<div class="phead"><div><h1>Health</h1><p class="muted small">Is everything working, and what to do when it is not.</p></div></div>
      <section class="card"><div id="hl-page"></div></section>`;
    const page = createHealthPage(el.querySelector('#hl-page'), {
      h24: () => clockPref.h24,
      // a day with damaged clips opens in Footage, on its own vehicle
      openDay: (id, day) => { setVehicle(id); go(`#/footage?day=${encodeURIComponent(day)}`); }
    });
    return { unmount() { page.destroy(); } };
  }
};
