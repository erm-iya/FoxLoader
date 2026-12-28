async function createLinkPanel(tab, settings) {
  const labels = await (await fetch(chrome.runtime.getURL('popup/link-labels.json'))).json();
  const toggle = document.getElementById('linkToggle');
  const search = document.getElementById('linkSearch');
  const list = document.getElementById('linkList');
  const count = document.getElementById('linkCount');
  const feedback = document.getElementById('linkFeedback');
  const pages = document.getElementById('linkPages');
  const prev = document.getElementById('linkPrev');
  const next = document.getElementById('linkNext');
  const pending = new Set();
  const sent = new Set();
  const renderedItems = new Map();
  let renderedSignature = '';
  let text = labels.en;
  let snapshot = { state: 'loading', items: [], total: 0, index: 0, pages: 0 };
  let revision = 0;
  let message = '';
  toggle.checked = settings.linkDetectionEnabled !== false;

  function showMessage(state) {
    message = state;
    feedback.dataset.state = state;
    feedback.textContent = text[state] || '';
  }

  function updateButton(button, link) {
    const busy = pending.has(link.url);
    const done = sent.has(link.url);
    button.disabled = busy || done;
    button.textContent = busy ? '…' : done ? text.done : text.send;
    button.setAttribute('aria-label', `${button.textContent} ${link.file_name}`);
  }

  async function send(link) {
    if (pending.has(link.url) || sent.has(link.url)) return;
    pending.add(link.url);
    showMessage('');
    render();
    try {
      const reply = await chrome.runtime.sendMessage({
        action: 'review_download_link', tabId: tab.id, url: link.url, file_name: link.file_name
      });
      if (reply?.state === 'sent') sent.add(link.url);
      showMessage(reply?.state || 'error');
    } catch {
      showMessage('error');
    } finally {
      pending.delete(link.url);
      render();
    }
  }

  function render() {
    const { state, items, total, index, pages: pageCount } = snapshot;
    count.textContent = total;
    search.hidden = !total && !search.value;
    list.hidden = !items.length;
    pages.hidden = pageCount < 2;
    prev.disabled = index === 0;
    next.disabled = index + 1 >= pageCount;
    document.getElementById('linkPage').textContent = `${index + 1} / ${pageCount}`;
    if (state !== 'ready') showMessage(state);
    else if (!items.length) showMessage(total ? 'noMatches' : 'empty');
    else if (!['sent', 'stale', 'error'].includes(message)) showMessage('');

    const nextSignature = items.map(link => `${link.url}\0${link.file_name}\0${link.ext}\0${link.host}`).join('\n');
    renderedItems.clear();
    for (const link of items) renderedItems.set(link.url, link);

    // Update existing buttons in place when the list items haven't changed so live discovery refreshes
    // never detach a Send button between pointerdown and click.
    if (nextSignature === renderedSignature && list.children.length === items.length) {
      const existingButtons = list.querySelectorAll('button.btn-download-sm');
      existingButtons.forEach((button, idx) => {
        if (items[idx]) updateButton(button, items[idx]);
      });
      if (list.contains(document.activeElement) && document.activeElement.disabled) {
        const nextFocusable = Array.from(existingButtons).find(b => !b.disabled);
        (nextFocusable || (search.hidden ? toggle : search)).focus({ preventScroll: true });
      }
      return;
    }

    renderedSignature = nextSignature;
    const focused = list.contains(document.activeElement) ? document.activeElement : null;
    const buttons = [];
    const rows = items.map(link => {
      const row = document.createElement('div');
      row.className = 'media-item';
      const info = document.createElement('div');
      info.className = 'media-info';
      const name = document.createElement('bdi');
      name.className = 'media-name';
      name.textContent = link.file_name;
      name.title = link.url;
      const host = document.createElement('span');
      host.className = 'link-host';
      host.dir = 'ltr';
      host.textContent = [link.ext.toUpperCase(), link.host].filter(Boolean).join(' · ');
      info.append(name, host);
      const button = document.createElement('button');
      button.className = 'btn-download-sm';
      button.type = 'button';
      button.dataset.url = link.url;
      updateButton(button, link);
      buttons.push(button);
      row.append(info, button);
      return row;
    });
    list.replaceChildren(...rows);
    if (focused) {
      const replacement = buttons.find(b => b.dataset.url === focused.dataset.url && !b.disabled);
      (replacement || (search.hidden ? toggle : search)).focus({ preventScroll: true });
    }
  }

  list.addEventListener('click', (event) => {
    const button = event.target?.closest?.('button.btn-download-sm');
    if (!button || button.disabled) return;
    const link = renderedItems.get(button.dataset.url);
    if (link) send(link);
  });

  async function refresh(index = snapshot.index) {
    const current = ++revision;
    let result;
    if (toggle.checked && tab?.id && /^https?:/.test(tab.url)) {
      try {
        result = await chrome.tabs.sendMessage(tab.id, {
          action: 'get_download_links', query: search.value, index
        }, { frameId: 0 });
      } catch { /* A restricted page or a tab opened before the extension was loaded. */ }
    }
    if (current !== revision) return;
    snapshot = result || { state: toggle.checked ? 'unavailable' : 'disabled', items: [], total: 0, index: 0, pages: 0 };
    if (snapshot.state === 'disabled' || snapshot.state === 'excluded') search.value = '';
    render();
  }

  function setLanguage(lang) {
    text = labels[lang] || labels.en;
    document.getElementById('linkTitle').textContent = text.title;
    toggle.title = text.toggle;
    search.placeholder = text.search;
    search.setAttribute('aria-label', text.search);
    prev.textContent = text.prev;
    next.textContent = text.next;
    showMessage(message);
    render();
  }

  toggle.addEventListener('change', async () => {
    await chrome.storage.local.set({ linkDetectionEnabled: toggle.checked });
    await refresh(0);
  });
  search.addEventListener('input', () => refresh(0));
  prev.addEventListener('click', () => refresh(snapshot.index - 1));
  next.addEventListener('click', () => refresh(snapshot.index + 1));
  return { refresh, setLanguage };
}
