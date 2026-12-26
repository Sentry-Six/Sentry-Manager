function reportFolders(report, root) {
  if (root.folders) return root.folders;
  return report.roots.some(r => Array.isArray(r.folders)) ? [] : (root.examples || []);
}
const folderGroups = {savedclips:'Saved', sentryclips:'Sentry', recentclips:'Recent'};
function folderDate(name) {
  const match = /^(\d{4}-\d\d-\d\d)(?:_([01]\d|2[0-3])-([0-5]\d)-([0-5]\d))?$/.exec(name);
  if (!match) return null;
  const date = new Date(match[1] + 'T00:00:00Z');
  if (!Number.isFinite(+date) || date.toISOString().slice(0, 10) !== match[1]) return null;
  const day = date.toLocaleDateString('en-US', {month:'short', day:'numeric', timeZone:'UTC'});
  return {day:match[1], key:name, label:match[2] ? day + ' · ' + match.slice(2).join(':') : day};
}

export function folderAccessText(report, blocked) {
  if (!report) return '';
  if (report.storage?.blocked || (!blocked && !report.readOnlyCount)) return report.storage?.message || '';
  if (blocked) return 'Shrinking is waiting for folder access. Fix the permissions, then check again.';
  return "Fix the folder permissions and shrinking can continue on the next check. Everything else keeps going.";
}

export function folderNotice(job, source, today) {
  const report = job ? job.folderWarning || job.permissionBlock : source?.folderAccess;
  const blocked = report?.storage?.blocked === true || (job ? job.state === 'paused' && Boolean(job.permissionBlock) : source?.blocked === true);
  const text = job?.state === 'paused' && job.permissionBlock && !report?.storage?.blocked
    ? 'Shrinking is paused because the remaining clips need folder access. Fix their permissions, then check again.'
    : folderAccessText(report, blocked);
  const notice = {blocked, storage:report?.storage, text, report};
  const count = report?.readOnlyCount;
  if (!count || report.storage?.blocked) return notice;
  const grouped = new Map();
  let newest = folderDate(report.newestFolder?.split('/').pop()), shown = 0, recent = true;
  for (const root of report.roots || []) {
    for (const entry of reportFolders(report, root)) {
      const path = entry.folder;
      if (typeof path !== 'string') continue;
      const base = root.root?.replace(/\/$/, '');
      const relative = base && path.startsWith(base + '/') ? path.slice(base.length + 1) : path;
      const group = folderGroups[[base?.split('/').pop(), ...relative.split('/')].map(part => part?.toLowerCase()).find(part => Object.hasOwn(folderGroups, part))] || 'Other';
      const leaf = path.split('/').pop(), date = folderDate(leaf);
      const age = today && date ? (Date.parse(today) - Date.parse(date.day)) / 86400000 : NaN;
      recent &&= age >= 0 && age <= 1;
      if (date && (!newest || date.key > newest.key)) newest = date;
      if (!grouped.has(group)) grouped.set(group, []);
      grouped.get(group).push({...entry, relative, role:root.role, label:date?.label || leaf || path});
      shown++;
    }
  }
  const groups = [...Object.values(folderGroups), 'Other'].filter(g => grouped.has(g)).map(name =>
    ({name, items:grouped.get(name).sort((a,b) => b.relative.localeCompare(a.relative))}));
  const title = `${count.toLocaleString()}${recent && shown === count ? ' new' : ''} ${count === 1 ? 'folder' : 'folders'} can't be shrunk yet`;
  return {...notice, title, groups, newest:newest?.label, shown, count};
}

const platformTips = {
  unraid:'On Unraid, open Tools › Docker Safe New Perms and check which shares it will change.',
  truenas:'On TrueNAS SCALE, edit the dataset permissions or ACL and give the app user write access.',
  synology:'On Synology, open File Station and allow the app user to write to the shared folder.',
  qnap:'On QNAP, open File Station and allow the app user to write to the shared folder.',
  'docker-desktop':'In Docker Desktop, check folder sharing and give the app write access to the original Windows or Mac folder.',
};
const shellQuote = value => "'" + value.replaceAll("'", "'\\''") + "'";
export function folderFix(report) {
  const host = report.fixHost, steps = new Set(), notes = new Set(), recursive = [], single = [], chmod = [];
  const uid = report.processUid, gid = report.processGid, owner = `${uid}:${gid}`;
  const identityKnown = [uid,gid].every(id => Number.isSafeInteger(id) && id >= 0);
  let network = false;
  const container = /^[a-f0-9]{12,64}$/.test(host?.containerId) ? host.containerId.slice(0, 12) : 'YOUR_CONTAINER';
  const rootCommand = host?.docker ? `docker exec -u 0 ${container} ` : 'sudo ';
  const ownerCommand = host?.docker ? `docker exec -u ${owner} ${container} ` : 'sudo ';
  for (const root of report.roots || []) {
    for (const entry of reportFolders(report, root)) {
      const fs = entry.filesystem;
      if (['9p','drvfs','virtiofs','grpcfuse','osxfs'].includes(fs)) {
        steps.add(root.readOnlySource
          ? 'In the Windows folder’s Properties → Security, give the user running Docker Desktop Read & execute access.'
          : 'On Windows, open the folder’s Properties → Security and give the user running Docker Desktop Modify access.');
        steps.add('Check host folder sharing in Docker Desktop, or move the footage into a Docker volume.');
        if (entry.mountReadOnly && !root.readOnlySource) steps.add('Reconnect the destination or replacement footage mount with write access.');
        continue;
      }
      if (root.readOnlySource) {
        steps.add('Give the app user permission to read and enter the source folders on the machine that stores the footage.');
        continue;
      }
      if (entry.refusedByServer || ['nfs','nfs4','cifs','smb3','smbfs'].includes(fs)) {
        network = true;
        steps.add(fs?.startsWith('nfs')
          ? 'On the NAS, allow the user mapped by the NFS share to write. With root squashing, even Docker’s root user cannot change ownership.'
          : 'The app has no write access here. Check the permissions on the NAS: the user name this share signs in with needs write access to the footage folder and everything in it.');
        continue;
      }
      steps.add(platformTips[host?.platform] || 'Give the app write access in the folder permissions on the machine that stores the clips.');
      const path = entry.folder, base = root.root?.replace(/\/$/, '');
      if (entry.mountReadOnly) {
        steps.add('The storage is connected as read-only. Enable writing on the mount before checking again.');
        continue;
      }
      if (entry.pathLossy || (host?.containerized && !host.docker) || !host || !fs || !identityKnown || !base || !path?.startsWith('/') || path.split('/').some(p => p === '.' || p === '..') ||
          !(path === base || path.startsWith(base + '/'))) continue;
      const target = shellQuote(path);
      // A root, group or ancestor can also hold healthy footage. Only recurse in a confirmed leaf.
      (entry.leaf === true ? recursive : single).push(target);
      if (/^[0-7]{4}$/.test(entry.mode) && (parseInt(entry.mode,8) & 0o300) !== 0o300) chmod.push(target);
    }
  }
  // One command per action, one folder per continued line, so a long list stays readable.
  const run = (prefix, action, targets) => {
    const list = [...new Set(targets)];
    if (!list.length) return [];
    const args = list.length === 1 ? ' ' + list[0] : ' \\\n' + list.map(t => '  ' + t).join(' \\\n');
    return [prefix + action + ' --' + args];
  };
  const commands = [...run(rootCommand, 'chown -R ' + owner, recursive), ...run(rootCommand, 'chown ' + owner, single), ...run(ownerCommand, 'chmod u+wx', chmod)];
  // A warning saved by an older build has no machine details; the next folder check adds them.
  if (!host) steps.add('The exact steps for this machine appear after the next folder check, within a few minutes.');
  if (commands.length) {
    steps.add(host.docker ? 'Run this in a shell on the computer that runs Docker.' : 'Run this on the computer that runs the app.');
    if (host.platform === 'docker-desktop') steps.add('On Windows, use a WSL shell with access to Docker.');
    if (host.docker && container === 'YOUR_CONTAINER') steps.add('Replace YOUR_CONTAINER with the app’s container name.');
  }
  if (identityKnown && (network || commands.length)) notes.add(network ? `Set the uploader (such as Sentry USB) to use the writable share account mapped to ${owner}.`
    : `To stop this happening again, have the uploader (such as Sentry USB) write as ${owner}.`);
  if (!network && commands.length && host.platform !== 'docker-desktop')
    notes.add(`For rsync uploads that can set ownership, use --chown=${owner}. Only if everyone should be able to write to this share, add --chmod=D777,F666.`);
  return {steps:[...steps], notes:[...notes], command:commands.join('\n'), copyLabel:'Copy'};
}

// The host supplies its sheet opener and escaping helper. Other shells use native disclosures.
export function folderControls(host, esc, openSheet) {
  let previous = '', dialog, fixOpen = false;
  const panelId = 'folder-fix-' + Math.random().toString(36).slice(2, 10);
  function close() { if (dialog?.open) dialog.close(); }
  function update(notice) {
    const key = JSON.stringify([notice.title, notice.report, !!notice.groups]);
    if (key === previous) return;
    previous = key;
    close();
    host.replaceChildren();
    if (!notice.groups) return;
    const {groups, shown, count, report} = notice;
    const fix = folderFix(report);
    const pills = groups.map(g => `<span>${esc(g.name)} <b>${g.items.length}</b></span>`).join('');
    const list = groups.map(g => `<section><h4>${esc(g.name)}</h4><ul>${g.items.map(e =>
      `<li><details><summary>${esc(e.label)}</summary><small>${esc([e.role, e.relative].filter(Boolean).join(' · '))}<br>${e.refusedByServer ? 'Writing is refused here by the NAS or computer that holds the footage' : `Owner ${esc(e.ownerUid ?? '?')}:${esc(e.ownerGid ?? '?')} · Mode ${esc(e.mode || '?')} · App ${esc(report.processUid ?? '?')}:${esc(report.processGid ?? '?')}`}</small></details></li>`).join('')}</ul></section>`).join('');
    const partial = shown < count ? `<p>Showing ${shown} of ${count} folders. Check again to refresh the list.</p>` : '';
    const inventory = `${partial}<div class="folder-list" tabindex="0" role="region" aria-label="Folders by footage group">${list}</div>`;
    const fixBody = fix.steps.map(s => '<p>' + esc(s) + '</p>').join('') +
      (fix.command ? '<pre><code>' + esc(fix.command) + '</code></pre><button type="button" data-copy-folders>' + fix.copyLabel + '</button><small role="status"></small>' : '') +
      fix.notes.map(s => '<p><small>' + esc(s) + '</small></p>').join('');
    // With a sheet host, How to fix is a plain button in the button row and its steps open in a panel below it.
    const fixToggle = openSheet
      ? `<button type="button" data-fix-toggle aria-expanded="${fixOpen}" aria-controls="${panelId}">How to fix</button>`
      : '<details class="folder-fix"><summary>How to fix</summary>' + fixBody + '</details>';
    host.innerHTML = `<div class="folder-pills">${pills}${notice.newest ? '<span>Newest: ' + esc(notice.newest) + '</span>' : ''}</div>
      <div class="folder-actions">${openSheet ? '<button type="button" aria-haspopup="dialog" data-see-folders>See folders</button>' : '<details><summary>See folders</summary>' + inventory + '</details>'}
      ${fixToggle}</div>${openSheet ? `<div class="folder-fix" id="${panelId}" data-fix-panel${fixOpen ? '' : ' hidden'}>${fixBody}</div>` : ''}`;
    host.querySelector('[data-fix-toggle]')?.addEventListener('click', event => {
      fixOpen = !fixOpen;
      event.currentTarget.setAttribute('aria-expanded', String(fixOpen));
      host.querySelector('[data-fix-panel]').hidden = !fixOpen;
    });
    host.querySelector('[data-see-folders]')?.addEventListener('click', event => {
      const content = host.ownerDocument.createElement('div');
      content.className = 'folder-sheet';
      content.innerHTML = '<h2>Folders waiting for access</h2>' + inventory;
      openSheet(content, {anchor:event.currentTarget});
      dialog = content.closest('dialog');
    });
    host.querySelector('[data-copy-folders]')?.addEventListener('click', async event => {
      const status = event.currentTarget.nextElementSibling;
      try { await navigator.clipboard.writeText(fix.command); status.textContent = 'Copied'; }
      catch { status.textContent = 'Select the command and copy it.'; }
    });
  }
  return {update, close};
}
