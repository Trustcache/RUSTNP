(() => {
  const themes = window.NPGO_THEMES;
  if (!themes?.length) return;

  // Lucide icon paths (ISC), inlined so the preview can run offline.
  const icons = {
    home: '<path d="m3 10 9-7 9 7v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/><path d="M9 21v-8h6v8"/>',
    calendar: '<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M16 3v4M8 3v4M3 10h18"/>',
    grid: '<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>',
    scan: '<path d="M4 7V5a1 1 0 0 1 1-1h2m10 0h2a1 1 0 0 1 1 1v2m0 10v2a1 1 0 0 1-1 1h-2M7 20H5a1 1 0 0 1-1-1v-2M7 12h10"/>',
    more: '<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>',
    moreVertical: '<circle cx="12" cy="5" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="12" cy="19" r="1"/>',
    close: '<path d="m18 6-12 12M6 6l12 12"/>',
    bell: '<path d="M18 8a6 6 0 0 0-12 0c0 7-3 7-3 9h18c0-2-3-2-3-9m-8 12a2 2 0 0 0 4 0"/>',
    back: '<path d="m12 19-7-7 7-7m-7 7h14"/>',
    chevron: '<path d="m9 18 6-6-6-6"/>',
    barcode: '<path d="M4 7v10m3-10v10m3-10v10m4-10v10m3-10v10m3-10v10"/>',
    sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"/>',
    moon: '<path d="M20.9 13.35A9 9 0 0 1 10.65 3.1 9 9 0 1 0 20.9 13.35Z"/>',
    settings: '<circle cx="12" cy="12" r="3"/><path d="M12 2v3m0 14v3M2 12h3m14 0h3M5 5l2 2m10 10 2 2M5 19l2-2M17 7l2-2"/>',
  };
  const icon = name => `<svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${icons[name]}</svg>`;
  const $ = s => document.querySelector(s);
  const figures = [...document.querySelectorAll('figure[data-mode]')];
  const state = {
    theme: themes.find(theme => theme.id === 'rose_tide') ?? themes[0],
    layout: 'compare', screen: 'home', lesson: null, barcode: false, barcodeHome: true,
    timetableMenu: false, timetableTests: false, showOal: true,
    attendance: 'idle', editingRemark: false, remark: '', noticeRead: false,
  };
  const nav = [
    ['home', 'home', 'Home'], ['timetable', 'calendar', 'Timetable'], ['modules', 'grid', 'Modules'],
    ['attendance', 'scan', 'Scan'], ['more', 'more', 'More'],
  ];
  const headings = {
    home: ['Good afternoon, Jamie', 'Wednesday 19 Aug'], timetable: ['Timetable', '17 – 21 Aug 2026'],
    modules: ['Modules', 'Semester 1 · Year 2'], attendance: ['Attendance', ''], more: ['More', ''],
    settings: ['Settings', ''], notifications: ['Notifications', ''],
  };
  const lessons = {
    wd: ['WD', 'Web Development', '09:00', '11:00', 'Blk 31 #05-08', 'WD101'],
    ux: ['UR', 'User Research', '11:00', '12:00', 'Blk 31 #04-12', 'UX201'],
    id: ['ID', 'Interaction Design', '13:00', '15:00', 'Blk 31 #04-12', 'ID210'],
    dm: ['DM', 'Digital Media', '15:00', '16:00', 'Blk 31 #06-03', 'DM215'],
  };
  const today = [['wd', 'present', 'Checked in'], ['id', '', ''], ['dm', '', '']];
  const days = ['Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday'];
  const week = [
    [['wd'], ['id', '13:30', '16:30']],
    [['ux'], ['dm', '14:00', '16:00']],
    [['wd'], ['id'], ['dm']],
    [['ux', '09:00', '11:00'], ['dm', '12:30', '15:00', 'Home-based Learning', true]],
    [['id', '11:00', '13:30']],
  ];
  const toMinutes = time => Number(time.slice(0, 2)) * 60 + Number(time.slice(3));
  const barSlot = key => new TextEncoder().encode(key.trim())
    .reduce((hash, byte) => (Math.imul(hash, 33) + byte) >>> 0, 0) % 6;
  const roleGroups = [
    ['Actions & accents', [
      ['primary', 'Primary action'], ['on-primary', 'Primary label'], ['primary-pressed', 'Pressed action'],
      ['on-primary-pressed', 'Pressed label'], ['secondary', 'Secondary action'], ['on-secondary', 'Secondary label'],
      ['accent', 'Accent'], ['accent-text', 'On accent'],
    ]],
    ['Surfaces & outlines', [
      ['background', 'Background'], ['surface', 'Card surface'], ['surface-alt', 'Raised surface'], ['divider', 'Border / divider'],
      ['primary-tint', 'Brand tint'], ['primary-tint-deep', 'Selected tint'], ['primary-deep', 'Deep brand'], ['hero', 'Home hero'],
    ]],
    ['Typography', [
      ['text-strong', 'Heading'], ['text', 'Body'], ['muted', 'Muted text'], ['primary-text', 'Brand text'], ['primary-soft', 'Hero details'],
    ]],
    ['Status colors', [['success', 'Success'], ['warning', 'Warning'], ['danger', 'Error / absence'], ['info', 'Information']]],
    ['Timetable bars', ['Primary', 'Info', 'Deep primary', 'Success', 'Warning', 'Danger'].map((label, slot) => [`bar-${slot}`, label, slot])],
  ];

  const swatches = colors => `<span class="mini" aria-hidden="true">${['primary', 'secondary', 'accent'].map(key => `<i style="background:${colors[key]}"></i>`).join('')}</span>`;
  const themeChoice = (theme, mode) => `<button type="button" class="theme-choice" data-action="theme:${theme.id}" aria-pressed="${theme === state.theme}">${swatches(theme[mode])}<span>${theme.name}</span></button>`;
  const action = (key, label, variant = '', symbol = '') => `<button type="button" class="action ${variant}" data-action="${key}">${symbol ? icon(symbol) : ''}${label}</button>`;
  const iconButton = (key, label, symbol, mark = false, expanded) => `<button type="button" class="icon-button" aria-label="${label}" title="${label}" data-action="${key}"${expanded === undefined ? '' : ` aria-expanded="${expanded}"`}>${icon(symbol)}${mark ? '<span class="bell-mark"></span>' : ''}</button>`;

  function home() {
    const [ , name, start, end, room ] = lessons.id;
    return `<div class="hero"><small>NEXT UP · ${start}–${end}</small><h4>${name}</h4><p>${room}</p>
      <div class="count"><small>STARTS IN</small><strong>18m 42s</strong></div></div>
      ${state.barcodeHome ? `<button type="button" class="card barcode-toggle" data-action="barcode" aria-expanded="${state.barcode}">${icon('barcode')}<span>${state.barcode ? 'Hide student barcode' : 'Show student barcode'}</span>${icon('chevron')}</button>
      ${state.barcode ? '<div class="barcode"><svg class="barcode-bars" viewBox="0 0 220 30" preserveAspectRatio="none" aria-hidden="true"><path d="M3 2v26m7-26v26m3-26v26m9-26v26m8-26v26m10-26v26m7-26v26m4-26v26m7-26v26m12-26v26m8-26v26m4-26v26m8-26v26m8-26v26m9-26v26m7-26v26m4-26v26m8-26v26m9-26v26m5-26v26m7-26v26m8-26v26m5-26v26m10-26v26m8-26v26m9-26v26m9-26v26m4-26v26m8-26v26m10-26v26m6-26v26" stroke="#111" stroke-width="2"/></svg>Sample ID · 260001</div>' : ''}` : ''}
      <p class="kicker">Today</p><ul class="courses">${today.map(([id, tone, mark]) => {
        const [, title, time, , location] = lessons[id];
        return `<li class="course"><time>${time}</time><div><h4>${title}</h4><p class="muted">${location}${mark ? ` · <strong class="status-text ${tone}">${mark}</strong>` : ''}</p></div></li>`;
      }).join('')}</ul>`;
  }

  function classAt(day, index) {
    const [id, start, end, room, oal] = week[day][index];
    const [code, subject, defaultStart, defaultEnd, defaultRoom, module] = lessons[id];
    return { code, subject, start: start ?? defaultStart, end: end ?? defaultEnd, room: room ?? defaultRoom, module, oal };
  }

  function timetable(mode) {
    const { bars, todayLabel } = state.theme.timetable[mode];
    return `<div class="week-days" style="--today-label:${todayLabel}"><span></span>
      ${days.map((day, i) => `<div class="day${i === 2 ? ' today' : ''}"${i === 2 ? ' aria-current="date"' : ''}>${day.slice(0, 3)}<strong>${17 + i}</strong></div>`).join('')}</div>
      <div class="calendar" aria-label="Weekly class schedule">
      ${Array.from({ length: 9 }, (_, i) => {
        const hour = 9 + i;
        return `<div class="hour-line" style="top:${i * 56}px"><time>${hour % 12 || 12}${hour < 12 ? 'am' : 'pm'}</time></div>`;
      }).join('')}
      <div class="week-columns">${week.map((rows, day) => `<div class="week-column${day === 2 ? ' today' : ''}">${rows.map((_, index) => {
        const { code, subject, start, end, room, module, oal } = classAt(day, index);
        if (oal && !state.showOal) return '';
        const [fill, label] = bars[barSlot(module || subject)];
        const top = (toMinutes(start) - 9 * 60) * 56 / 60 + 2;
        const height = Math.max(28, (toMinutes(end) - toMinutes(start)) * 56 / 60 - 4);
        const description = `${days[day]}, ${start}–${end}, ${subject}, ${room}`;
        return `<button type="button" class="class-bar" data-action="lesson:${day}-${index}" aria-label="${description}" title="${description}"
          style="top:${top}px;height:${height}px;--bar:${fill};--bar-label:${label}"><strong>${code}</strong>${room.replace(' #', '|#').split('|').map(line => `<span>${line}</span>`).join('')}</button>`;
      }).join('')}</div>`).join('')}</div></div>
      <button type="button" class="card tests-strip" data-action="timetable-tests" aria-expanded="${state.timetableTests}"><strong>CT &amp; Exam</strong><span>1 scheduled</span></button>
      ${state.timetableTests ? '<div class="card tests-panel"><h4>CT &amp; Exam</h4><p><strong>Interaction Design</strong> <span class="status-text late">CT</span></p><p class="muted">Mon 24 Aug 2026 · 10:00–11:00<br>Blk 31 #04-12 · Seat 16</p></div>' : ''}`;
  }

  function classDetails(mode) {
    const [day, index] = state.lesson.split('-').map(Number);
    const { subject, start, end, room, module } = classAt(day, index);
    return `<div class="class-overlay"><section class="card class-dialog" role="dialog" aria-labelledby="class-title-${mode}">
      ${iconButton('close-lesson', 'Close class details', 'close')}
      <h4 id="class-title-${mode}">${subject}</h4><dl>
      <div><dt>Date</dt><dd>${days[day]}, ${17 + day} August 2026</dd></div>
      <div><dt>Time</dt><dd>${start} – ${end}</dd></div><div><dt>Location</dt><dd>${room}</dd></div>
      <div><dt>Module</dt><dd>${module}</dd></div></dl></section></div>`;
  }

  function attendance() {
    if (state.attendance === 'idle') return `<div class="stack"><div class="card scan-stage">${icon('scan')}<h4>Scan for attendance</h4><p class="muted">Interaction Design · 13:00</p></div>${action('scan', 'Try sample check-in', 'primary fill', 'scan')}</div>`;
    return `<div class="stack attendance">
      <div class="card status-box late"><strong>Attendance: Late</strong><p>Wednesday 19 Aug · 13:07</p></div>
      <div class="card"><div class="between"><p class="kicker" style="margin:0">Scanned lesson</p><strong class="status-text late">Late</strong></div><h4>Interaction Design</h4><p class="muted">13:00–15:00 · Blk 31 · 04-12</p></div>
      <div class="card"><h4>Module attendance</h4><dl class="status-list"><div><dt>Present</dt><dd class="status-text present">8 lessons</dd></div><div><dt>Late</dt><dd class="status-text late">1 lesson</dd></div><div><dt>Absent</dt><dd class="status-text absent">1 lesson</dd></div></dl></div>
      ${state.editingRemark ? `<form class="card stack"><label class="remark-label">Late remark<input class="remark-input" name="remark" required maxlength="120" autocomplete="off"></label>
        <button class="action primary fill" type="submit">Submit</button>${action('cancel-remark', 'Cancel', 'fill')}</form>` : `
        ${state.remark ? '<p class="card saved-remark" role="status"><strong>Saved: </strong><span></span></p>' : ''}
        ${action('remark', state.remark ? 'Edit remark or reason' : 'Enter remark or reason', 'secondary fill')}
        ${action('reset-scan', 'Reset sample', 'fill')}`}
    </div>`;
  }

  function settings(mode) {
    return `<div class="card"><h4>Appearance</h4><p class="kicker">Theme preview</p>
      <div class="segmented" role="group" aria-label="Theme preview layout">${[['compare', 'Compare'], ['light', 'Light'], ['dark', 'Dark']].map(([id, name]) => `<button type="button" data-action="layout:${id}" aria-pressed="${id === state.layout}">${name}</button>`).join('')}</div>
      <p class="kicker">Color</p><div class="app-theme-grid" role="group" aria-label="Color">${themes.map(theme => themeChoice(theme, mode)).join('')}</div>
      <label class="setting-row between">Barcode on Home <input type="checkbox" name="barcode-home"${state.barcodeHome ? ' checked' : ''}></label></div>`;
  }

  function modules() {
    return `<div class="stack">${Object.values(lessons).map(([code, title, , , room]) => `<article class="card module"><div class="between"><h4>${title}</h4><span class="accent-badge">${code}</span></div><p class="muted">${room}</p></article>`).join('')}</div>`;
  }

  function notifications() {
    return `<div class="card notice info"><div class="between"><h4>Room change</h4>${state.noticeRead ? '' : '<span class="accent-badge">New</span>'}</div>
      <p>Interaction Design has moved to Blk 31 · 04-12.</p><p class="muted">Wednesday · 10:15</p></div>
      ${state.noticeRead ? '' : `<div class="lesson">${action('read-notice', 'Mark as read', 'secondary fill')}</div>`}`;
  }

  function renderScreens() {
    for (const figure of figures) {
      const { mode } = figure.dataset;
      const screen = figure.querySelector('.screen');
      const focus = screen.contains(document.activeElement) ? document.activeElement : null;
      const oldBody = screen.querySelector('.app-body');
      const sameScreen = screen.dataset.screen === state.screen;
      const scroll = sameScreen ? oldBody?.scrollTop : 0;
      screen.dataset.screen = state.screen;
      for (const [key, value] of Object.entries(state.theme[mode])) screen.style.setProperty(`--${key}`, value);
      const [title, detail] = headings[state.screen];
      const back = state.screen === 'settings' ? 'more' : state.screen === 'notifications' ? 'home' : '';
      const navScreen = back || state.screen;
      const contents = {
        home, timetable, attendance, modules, settings, notifications,
        more: () => `<div class="card stack"><h4>Jamie Tan</h4><p class="muted">School of Design & Environment</p>${action('screen:settings', 'Settings', 'secondary fill', 'settings')}</div>`,
      }[state.screen](mode);
      const modal = state.screen === 'timetable' && state.lesson !== null;
      const inert = modal ? ' inert' : '';
      screen.innerHTML = `<header class="app-header"${inert}>${back ? iconButton(`screen:${back}`, 'Back', 'back') : ''}<div><h3 tabindex="-1">${title}</h3>${detail ? `<small>${detail}</small>` : ''}</div>
        ${state.screen === 'home' ? iconButton('screen:notifications', 'Notifications', 'bell', !state.noticeRead) : ''}
        ${state.screen === 'timetable' ? `${iconButton('timetable-menu', 'Timetable options', 'moreVertical', false, state.timetableMenu)}
          ${state.timetableMenu ? '<div class="card timetable-menu"><label><input type="checkbox" name="show-oal"' + (state.showOal ? ' checked' : '') + '> Show OAL classes</label></div>' : ''}` : ''}</header>
        <div class="app-body"${inert}>${contents}</div>
        <nav class="app-nav"${inert} aria-label="${mode === 'light' ? 'Light' : 'Dark'} preview navigation">${nav.map(([id, symbol, text]) => `<button type="button" data-action="screen:${id}"${id === navScreen ? ' aria-current="page"' : ''}>${icon(symbol)}<span>${text}</span></button>`).join('')}</nav>${modal ? classDetails(mode) : ''}`;
      const remarkInput = screen.querySelector('input[name="remark"]');
      if (remarkInput) remarkInput.value = state.remark;
      const savedRemark = screen.querySelector('.saved-remark span');
      if (savedRemark) savedRemark.textContent = state.remark;
      if (scroll) screen.querySelector('.app-body').scrollTop = scroll;
      if (focus && !figure.hidden) {
        const replacement = [...screen.querySelectorAll('[data-action], input')].find(node =>
          node.tagName === focus.tagName && (
            (focus.dataset.action && node.dataset.action === focus.dataset.action) ||
            (focus.name && node.name === focus.name)
          ));
        (replacement ?? screen.querySelector('h3')).focus({ preventScroll: true });
      }
    }
  }

  function renderPalette() {
    for (const button of $('#library').querySelectorAll('button')) {
      button.setAttribute('aria-pressed', button.dataset.action === `theme:${state.theme.id}`);
    }
    $('#theme-name').textContent = state.theme.name;
    const openGroups = [...document.querySelectorAll('.role-group')].map(details => details.open);
    $('#roles').innerHTML = roleGroups.map(([name, roles], index) => `<details class="role-group"${(openGroups[index] ?? index === 0) ? ' open' : ''}>
      <summary>${name}</summary><table class="role-table"><thead><tr><th scope="col">Role</th><th scope="col">Light</th><th scope="col">Dark</th></tr></thead>
      <tbody>${roles.map(([key, label, slot]) => `<tr data-role="${key}"><th scope="row">${label}</th>${['light', 'dark'].map(mode => {
        const bar = slot === undefined ? null : state.theme.timetable[mode].bars[slot];
        const hex = bar ? bar[0] : state.theme[mode][key];
        return `<td><span class="token-value">${bar ? `<i class="token-bar" style="background:${hex};color:${bar[1]}" aria-hidden="true">Aa</i>` : `<i style="background:${hex}" aria-hidden="true"></i>`}<code>${hex}</code></span></td>`;
      }).join('')}</tr>`).join('')}</tbody></table></details>`).join('');
  }

  function setLayout(layout) {
    state.layout = layout;
    $('.pair').dataset.layout = layout;
    for (const figure of figures) figure.hidden = layout !== 'compare' && layout !== figure.dataset.mode;
    for (const button of $('.layout').querySelectorAll('button')) {
      button.setAttribute('aria-pressed', button.dataset.layout === layout);
    }
  }

  $('#library').innerHTML = themes.map(theme => themeChoice(theme, 'light')).join('');
  $('#theme-filter').addEventListener('input', event => {
    const query = event.target.value.trim().toLowerCase();
    let matches = 0;
    for (const button of $('#library').querySelectorAll('button')) {
      button.hidden = !button.textContent.toLowerCase().includes(query);
      if (!button.hidden) matches++;
    }
    $('#no-themes').hidden = matches !== 0;
    $('#library').scrollTop = 0;
  });
  for (const figure of figures) {
    const caption = figure.querySelector('figcaption');
    caption.insertAdjacentHTML('afterbegin', icon(figure.dataset.mode === 'light' ? 'sun' : 'moon'));
  }
  renderPalette();
  renderScreens();
  $('#unavailable').hidden = true;
  $('.workspace').hidden = false;

  function closeLesson(screen) {
    const selected = state.lesson;
    state.lesson = null;
    renderScreens();
    screen?.querySelector(`[data-action="lesson:${selected}"]`)?.focus({ preventScroll: true });
  }

  document.addEventListener('keydown', event => {
    if (event.key !== 'Escape') return;
    const screen = event.target.closest('.screen');
    if (state.lesson !== null) closeLesson(screen);
    else if (state.timetableMenu) {
      state.timetableMenu = false;
      renderScreens();
      screen?.querySelector('[data-action="timetable-menu"]')?.focus();
    }
  });

  document.addEventListener('click', event => {
    if (event.target.matches('.class-overlay')) {
      closeLesson(event.target.closest('.screen'));
      return;
    }
    const button = event.target.closest('button');
    if (!button) return;
    const command = button.dataset.action ?? '';
    const delimiter = command.indexOf(':');
    const key = delimiter < 0 ? command : command.slice(0, delimiter);
    const value = delimiter < 0 ? '' : command.slice(delimiter + 1);
    const fromScreen = button.closest('.screen');
    if (button.dataset.layout || key === 'layout') setLayout(button.dataset.layout ?? value);
    else if (key === 'theme') {
      state.theme = themes.find(theme => theme.id === value);
      renderPalette();
    } else if (key === 'screen') Object.assign(state, { screen: value, lesson: null, timetableMenu: false });
    else if (key === 'barcode') state.barcode = !state.barcode;
    else if (key === 'lesson') Object.assign(state, { lesson: value, timetableMenu: false });
    else if (key === 'close-lesson') { closeLesson(fromScreen); return; }
    else if (key === 'timetable-menu') state.timetableMenu = !state.timetableMenu;
    else if (key === 'timetable-tests') state.timetableTests = !state.timetableTests;
    else if (key === 'scan') state.attendance = 'late';
    else if (key === 'reset-scan') Object.assign(state, { attendance: 'idle', editingRemark: false, remark: '' });
    else if (key === 'remark') state.editingRemark = true;
    else if (key === 'cancel-remark') state.editingRemark = false;
    else if (key === 'read-notice') state.noticeRead = true;
    else return;
    renderScreens();
    if (key === 'remark') fromScreen.querySelector('input').focus();
    if (key === 'lesson') fromScreen.querySelector('[data-action="close-lesson"]').focus({ preventScroll: true });
    if (key === 'layout' && fromScreen.closest('figure').hidden) {
      $('.layout button[aria-pressed="true"]').focus();
    }
  });

  document.addEventListener('change', event => {
    if (event.target.name === 'barcode-home') state.barcodeHome = event.target.checked;
    else if (event.target.name === 'show-oal') {
      state.showOal = event.target.checked;
      state.timetableMenu = false;
      const screen = event.target.closest('.screen');
      renderScreens();
      screen.querySelector('[data-action="timetable-menu"]').focus();
      return;
    } else return;
    renderScreens();
  });

  document.addEventListener('submit', event => {
    const screen = event.target.closest('.screen');
    if (!screen) return;
    event.preventDefault();
    const input = event.target.elements.remark;
    if (!input.value.trim()) {
      input.value = '';
      input.reportValidity();
      return;
    }
    state.remark = input.value.trim();
    state.editingRemark = false;
    renderScreens();
    screen.querySelector('[data-action="remark"]').focus();
  });
})();
