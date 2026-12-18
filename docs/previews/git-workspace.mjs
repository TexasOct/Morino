// Both desktop previews work via file://. The frame owns the pane header and
// layout. The Git document owns its selected view, filters and file preview.
const GitPreview = (() => {
  const panes = new WeakMap();
  const frame = '<iframe class="git-embed" src="git-window-prototype.html?embedded=1" title="Git 日志与工作区变更"></iframe>';
  const views = [['log','提交日志','日志'], ['work','工作区','工作区'], ['topology','分支拓扑','拓扑']];
  const icon = name => `<svg class="ico" aria-hidden="true"><use href="#i-${name}"/></svg>`;
  const header = `
    <nav class="git-nav" aria-label="Git 视图">
      ${views.map(([view,title,short],i) => `<button type="button" data-git-view="${view}" aria-label="${title}" title="${title} (⌘${i+1})">
        <span class="git-long">${title}</span><span class="git-compact">${short}</span>${view==='work'?'<span class="git-count"></span>':''}
      </button>`).join('')}
      <i class="git-underline" aria-hidden="true"></i>
    </nav>`;
  const badge = `<div class="git-context">
    <span class="git-branch">${icon('branch')}<b></b></span>
    <span class="git-worktree">${icon('worktree')}<b></b></span>
  </div><button type="button" class="sp-icon" data-sp="gitSize"></button>`;
  const sizes = {
    '与会话并排': icon('panel'),
    '展开 Git': '<svg class="ico" aria-hidden="true" viewBox="0 0 24 24"><path d="M4 9V4h5m6 0h5v5m0 6v5h-5m-6 0H4v-5"/></svg>',
    '还原分栏': '<svg class="ico" aria-hidden="true" viewBox="0 0 24 24"><path d="M9 4v5H4m16 0h-5V4M4 15h5v5m6 0v-5h5"/></svg>'
  };
  function setSizeButton(button, title) {
    button.hidden = !title;
    if (!title || button.title === title) return;
    button.setAttribute('aria-label', title);
    button.title = title;
    button.innerHTML = sizes[title];
  }
  function positionIndicator(nav, animate = false) {
    const active = nav.querySelector('[aria-pressed=true]');
    if (!active || !active.offsetWidth) return;
    const inset = active.offsetWidth < 46 ? 2 : 6;
    nav.classList.toggle('switching', animate);
    nav.style.setProperty('--git-start', `${active.offsetLeft + inset}px`);
    nav.style.setProperty('--git-width', `${active.offsetWidth - inset * 2}px`);
  }
  function select(nav, view) {
    if (nav.dataset.selected === view) return;
    const animate = !!nav.dataset.selected;
    nav.dataset.selected = view;
    for (const button of nav.querySelectorAll('button')) {
      const active = button.dataset.gitView === view;
      button.setAttribute('aria-pressed', String(active));
      button.tabIndex = active ? 0 : -1;
    }
    positionIndicator(nav, animate);
  }
  function connect(el, nav) {
    const buttons = [...nav.querySelectorAll('button')];
    const choose = button => {
      panes.get(el)?.activate();
      const view = button.dataset.gitView;
      select(nav, view);
      el.contentWindow?.postMessage({ type:'morino.git.view', view }, '*');
    };
    for (const button of buttons) button.addEventListener('click', () => choose(button));
    nav.addEventListener('keydown', event => {
      const i = buttons.indexOf(event.target);
      const index = {ArrowLeft:i-1, ArrowRight:i+1, Home:0, End:buttons.length-1}[event.key];
      if (i<0 || index===undefined) return;
      event.preventDefault();
      const next = buttons[(index+buttons.length)%buttons.length];
      next.focus();
      choose(next);
    });
    const observer = new ResizeObserver(() => positionIndicator(nav));
    observer.observe(nav);
    select(nav, 'log');
  }
  function update(el, context, activate) {
    const previous = panes.get(el);
    const head = el.closest('article').querySelector('.sp-head');
    const nav = head.querySelector('.git-nav');
    if (!previous) connect(el, nav);
    nav.querySelector('.git-count').textContent = context.files.length;
    nav.querySelector('[data-git-view="work"]').setAttribute('aria-label', `工作区，${context.files.length} 个变更`);
    for (const key of ['branch','worktree']) {
      const chip = head.querySelector('.git-'+key);
      const text = context[key] || '';
      chip.hidden = !text;
      chip.querySelector('b').textContent = text;
      chip.title = (key === 'branch' ? '当前分支' : '工作树') + ' · ' + text;
    }
    const palette = getComputedStyle(document.documentElement);
    const colors = Object.fromEntries(['ink', 'secondary', 'line', 'wash', 'link'].map(key =>
      [key, palette.getPropertyValue('--' + key).trim()]));
    const payload = { ...context, colors, preview: new URLSearchParams(location.search).get('diff') === '1' };
    const signature = JSON.stringify(payload);
    const pane = { payload, signature, activate, nav, state:previous?.state };
    panes.set(el, pane);
    if (previous && previous.signature !== signature) send(el, pane);
  }
  function send(el, pane) {
    el.contentWindow?.postMessage({ type:'morino.git.context', ...pane.payload, state:pane.state }, '*');
  }
  window.addEventListener('message', event => {
    if (!event.data?.type?.startsWith?.('morino.git.')) return;
    const el = [...document.querySelectorAll('iframe.git-embed')].find(f => f.contentWindow === event.source);
    const pane = panes.get(el);
    if (!pane) return;
    switch (event.data.type) {
      case 'morino.git.ready': send(el, pane); break;
      case 'morino.git.state':
        pane.state = event.data.state;
        select(pane.nav, pane.state.view.view);
        break;
      case 'morino.git.activate': pane.activate(); break;
    }
  });
  return { frame, header, badge, setSizeButton, update };
})();
