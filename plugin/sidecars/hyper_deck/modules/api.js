(() => {
  const root = (window.HyperDeck = window.HyperDeck || {});

  const $ = (id) => document.getElementById(id);

  const t = (key, opts) =>
    window.i18next && window.i18next.isInitialized ? window.i18next.t(key, opts) : key;

  function apiFetch(url, options = {}) {
    if (window.sidecar && typeof window.sidecar.fetch === 'function') {
      return window.sidecar.fetch(url, options);
    }
    return fetch(url, options);
  }

  function isDark() {
    return document.documentElement.dataset.theme === 'dark';
  }

  function palette() {
    const dark = isDark();
    return {
      fg: dark ? '#F1F5F9' : '#0F172A',
      muted: dark ? '#8B9BB4' : '#64748B',
      grid: dark ? 'rgba(148,163,184,0.12)' : 'rgba(15,23,42,0.08)',
      tooltipBg: dark ? '#111621' : '#FFFFFF',
      tooltipBorder: dark ? 'rgba(148,163,184,0.22)' : 'rgba(15,23,42,0.12)',
      accent: dark ? '#38BDF8' : '#0284C7',
      indigo: dark ? '#818CF8' : '#6366F1',
      ok: dark ? '#34D399' : '#10B981',
      warn: dark ? '#FBBF24' : '#D97706',
      err: dark ? '#FB7185' : '#E11D48',
    };
  }

  function initThemeSync(onThemeChanged) {
    if (window.__AGY_HYPER_STANDALONE__) {
      const btn = $('btn-theme');
      btn.classList.remove('hidden');
      const saved = localStorage.getItem('agy-hyper-theme');
      const prefersDark = window.matchMedia?.('(prefers-color-scheme: dark)').matches;
      document.documentElement.dataset.theme =
        new URLSearchParams(location.search).get('theme') || saved || (prefersDark ? 'dark' : 'light');
      btn.addEventListener('click', () => {
        const next = isDark() ? 'light' : 'dark';
        document.documentElement.dataset.theme = next;
        localStorage.setItem('agy-hyper-theme', next);
        onThemeChanged();
      });
      return;
    }

    const syncFromHost = () => {
      const probe = document.createElement('span');
      probe.style.cssText = 'position:absolute;visibility:hidden;color:var(--background, #f7f8fa)';
      document.documentElement.appendChild(probe);
      const c = getComputedStyle(probe).color;
      probe.remove();
      const nums = (c.match(/[\d.]+/g) || []).map(Number);
      if (nums.length < 3) return;
      const scale = c.startsWith('color(') ? 1 : 255;
      const [r, g, b] = nums.slice(0, 3).map((v) => v / scale);
      const next = 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.5 ? 'dark' : 'light';
      if (document.documentElement.dataset.theme !== next) {
        document.documentElement.dataset.theme = next;
        onThemeChanged();
      }
    };

    syncFromHost();
    new MutationObserver(syncFromHost).observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['style', 'data-theme'],
    });
    window.addEventListener('message', (ev) => {
      if (ev.data?.type === 'theme-change') requestAnimationFrame(syncFromHost);
    });
  }

  let toastTimer = null;
  function showToast(msg) {
    const el = $('toast');
    el.textContent = msg;
    el.classList.remove('hidden');
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.add('hidden'), 2400);
  }

  function setTip(el, text) {
    if (!el) return;
    const s = String(text ?? '').trim();
    if (s) el.setAttribute('data-tip', s);
    else el.removeAttribute('data-tip');
  }

  let tooltipInitDone = false;
  function initCustomTooltips() {
    if (tooltipInitDone || typeof document === 'undefined' || !document.body) return;
    tooltipInitDone = true;
    const tipEl = document.createElement('div');
    tipEl.id = 'hyper-tooltip';
    tipEl.className = 'hyper-tooltip hidden';
    tipEl.setAttribute('role', 'tooltip');
    document.body.appendChild(tipEl);

    let activeAnchor = null;

    const hide = () => {
      activeAnchor = null;
      tipEl.classList.add('hidden');
    };

    const positionFor = (anchor) => {
      const text = anchor?.getAttribute('data-tip') || '';
      if (!text.trim()) {
        hide();
        return;
      }
      activeAnchor = anchor;
      tipEl.textContent = text;
      tipEl.classList.remove('hidden');
      const rect = anchor.getBoundingClientRect();
      const tipRect = tipEl.getBoundingClientRect();
      const pad = 8;
      const vw = window.innerWidth || 640;
      const vh = window.innerHeight || 480;

      let left = rect.left + rect.width / 2 - tipRect.width / 2;
      left = Math.max(pad, Math.min(vw - tipRect.width - pad, left));

      let top = rect.top - tipRect.height - 7;
      if (top < pad) {
        top = Math.min(vh - tipRect.height - pad, rect.bottom + 7);
      }
      tipEl.style.left = `${Math.round(left)}px`;
      tipEl.style.top = `${Math.round(top)}px`;
    };

    document.addEventListener('mouseover', (ev) => {
      const anchor = ev.target?.closest?.('[data-tip]');
      if (!anchor) {
        if (activeAnchor) hide();
        return;
      }
      if (anchor !== activeAnchor) positionFor(anchor);
    });

    document.addEventListener('mouseout', (ev) => {
      if (!activeAnchor) return;
      const next = ev.relatedTarget?.closest?.('[data-tip]');
      if (next !== activeAnchor) hide();
    });

    document.addEventListener('focusin', (ev) => {
      const anchor = ev.target?.closest?.('[data-tip]');
      if (anchor) positionFor(anchor);
    });

    document.addEventListener('focusout', () => hide());
    document.addEventListener('mousedown', () => hide());
    document.addEventListener('keydown', (ev) => {
      if (ev.key === 'Escape') hide();
    });
    window.addEventListener('scroll', hide, true);
    window.addEventListener('resize', hide);
  }

  /* Accessible Custom Dropdown Control (replaces native <select> chrome) */
  const customSelects = new Map();
  let selectGlobalBound = false;

  function closeAllCustomSelects(exceptId = '') {
    for (const [id, ctrl] of customSelects.entries()) {
      if (id === exceptId) continue;
      if (ctrl.open) ctrl.close(false);
    }
  }

  function bindGlobalSelectDismiss() {
    if (selectGlobalBound || typeof document === 'undefined') return;
    selectGlobalBound = true;
    document.addEventListener('mousedown', (ev) => {
      for (const ctrl of customSelects.values()) {
        if (ctrl.open && !ctrl.root.contains(ev.target)) {
          ctrl.close(false);
        }
      }
    });
    window.addEventListener('resize', () => closeAllCustomSelects());
    window.addEventListener('scroll', (ev) => {
      // Allow scrolling inside an open listbox menu itself
      for (const ctrl of customSelects.values()) {
        if (ctrl.open && ctrl.menu.contains(ev.target)) return;
      }
      closeAllCustomSelects();
    }, true);
  }

  function initCustomSelect(id, { options = [], value = '', onChange, align = 'left' } = {}) {
    const el = $(id);
    if (!el) return null;
    const trigger = el.querySelector('.hselect-trigger');
    const labelEl = el.querySelector('.hselect-label');
    const menu = el.querySelector('.hselect-menu');
    if (!trigger || !labelEl || !menu) return null;

    bindGlobalSelectDismiss();

    const ctrl = {
      id,
      root: el,
      trigger,
      labelEl,
      menu,
      align,
      open: false,
      items: [],
      value: String(value ?? ''),
      activeIdx: 0,
      renderedSig: '',
      onChange: typeof onChange === 'function' ? onChange : null,

      positionMenu() {
        const rect = trigger.getBoundingClientRect();
        const vw = window.innerWidth || 640;
        const vh = window.innerHeight || 480;
        const gap = 4;
        const minW = Math.max(Math.round(rect.width), align === 'right' ? 92 : 180);
        const maxW = Math.min(vw - 16, align === 'right' ? 140 : Math.max(minW, 420));
        menu.style.minWidth = `${minW}px`;
        menu.style.maxWidth = `${maxW}px`;

        const spaceBelow = vh - rect.bottom - gap - 8;
        const spaceAbove = rect.top - gap - 8;
        const maxH = Math.max(120, Math.min(260, Math.max(spaceBelow, spaceAbove)));
        menu.style.maxHeight = `${maxH}px`;

        const openUp = spaceBelow < 140 && spaceAbove > spaceBelow;
        if (openUp) {
          menu.style.top = 'auto';
          menu.style.bottom = `${Math.round(vh - rect.top + gap)}px`;
        } else {
          menu.style.bottom = 'auto';
          menu.style.top = `${Math.round(rect.bottom + gap)}px`;
        }

        if (align === 'right') {
          const rightOffset = Math.max(8, Math.round(vw - rect.right));
          menu.style.left = 'auto';
          menu.style.right = `${rightOffset}px`;
        } else {
          const leftOffset = Math.max(8, Math.min(vw - minW - 8, Math.round(rect.left)));
          menu.style.right = 'auto';
          menu.style.left = `${leftOffset}px`;
        }
      },

      syncHighlight() {
        const opts = menu.querySelectorAll('.hselect-opt');
        opts.forEach((opt, idx) => {
          const isFocused = idx === ctrl.activeIdx;
          opt.classList.toggle('focused', isFocused);
          if (isFocused) {
            opt.scrollIntoView?.({ block: 'nearest' });
          }
        });
      },

      openMenu(focusEnd = false) {
        if (!ctrl.items.length) return;
        closeAllCustomSelects(id);
        ctrl.open = true;
        trigger.setAttribute('aria-expanded', 'true');
        el.classList.add('open');
        menu.classList.remove('hidden');
        ctrl.positionMenu();
        const curIdx = ctrl.items.findIndex((it) => it.value === ctrl.value);
        ctrl.activeIdx = focusEnd ? ctrl.items.length - 1 : curIdx >= 0 ? curIdx : 0;
        ctrl.syncHighlight();
        menu.focus?.({ preventScroll: true });
      },

      close(returnFocus = false) {
        if (!ctrl.open) return;
        ctrl.open = false;
        trigger.setAttribute('aria-expanded', 'false');
        el.classList.remove('open');
        menu.classList.add('hidden');
        if (returnFocus) trigger.focus?.();
      },

      selectByIndex(idx, emit = true) {
        const item = ctrl.items[idx];
        if (!item) return;
        const prev = ctrl.value;
        ctrl.setValue(item.value);
        ctrl.close(true);
        if (emit && item.value !== prev && ctrl.onChange) {
          ctrl.onChange(item.value);
        }
      },

      setValue(nextVal) {
        ctrl.value = String(nextVal ?? '');
        el.dataset.value = ctrl.value;
        const matched = ctrl.items.find((it) => it.value === ctrl.value) || ctrl.items[0];
        if (matched) {
          labelEl.textContent = matched.label;
        }
        menu.querySelectorAll('.hselect-opt').forEach((opt) => {
          const sel = opt.dataset.optValue === ctrl.value;
          opt.classList.toggle('selected', sel);
          opt.setAttribute('aria-selected', String(sel));
        });
      },

      setOptions(items, selectedVal) {
        const normalized = (items || []).map((it) =>
          typeof it === 'string'
            ? { value: it, label: it }
            : { value: String(it.value ?? ''), label: String(it.label ?? it.value ?? '') }
        );
        const nextVal = selectedVal !== undefined ? String(selectedVal ?? '') : ctrl.value;
        const sig = JSON.stringify(normalized);
        ctrl.items = normalized;

        if (!ctrl.open && sig !== ctrl.renderedSig) {
          ctrl.renderedSig = sig;
          menu.innerHTML = normalized
            .map(
              (it, idx) =>
                `<button type="button" class="hselect-opt${it.value === nextVal ? ' selected' : ''}" role="option" aria-selected="${String(
                  it.value === nextVal
                )}" data-opt-idx="${idx}" data-opt-value="${escapeHtml(it.value)}" tabindex="-1">${escapeHtml(
                  it.label
                )}</button>`
            )
            .join('');
        }
        ctrl.setValue(nextVal);
      },
    };

    trigger.addEventListener('click', () => {
      if (ctrl.open) ctrl.close(false);
      else ctrl.openMenu(false);
    });

    trigger.addEventListener('keydown', (ev) => {
      if (ev.key === 'ArrowDown' || ev.key === 'Enter' || ev.key === ' ') {
        ev.preventDefault();
        ctrl.openMenu(false);
      } else if (ev.key === 'ArrowUp') {
        ev.preventDefault();
        ctrl.openMenu(true);
      } else if (ev.key === 'Escape') {
        ctrl.close(false);
      }
    });

    menu.addEventListener('click', (ev) => {
      const opt = ev.target.closest('.hselect-opt[data-opt-idx]');
      if (!opt) return;
      ctrl.selectByIndex(Number(opt.dataset.optIdx), true);
    });

    menu.addEventListener('keydown', (ev) => {
      if (!ctrl.open) return;
      if (ev.key === 'ArrowDown') {
        ev.preventDefault();
        ctrl.activeIdx = (ctrl.activeIdx + 1) % Math.max(1, ctrl.items.length);
        ctrl.syncHighlight();
      } else if (ev.key === 'ArrowUp') {
        ev.preventDefault();
        ctrl.activeIdx = (ctrl.activeIdx - 1 + ctrl.items.length) % Math.max(1, ctrl.items.length);
        ctrl.syncHighlight();
      } else if (ev.key === 'Home') {
        ev.preventDefault();
        ctrl.activeIdx = 0;
        ctrl.syncHighlight();
      } else if (ev.key === 'End') {
        ev.preventDefault();
        ctrl.activeIdx = Math.max(0, ctrl.items.length - 1);
        ctrl.syncHighlight();
      } else if (ev.key === 'Enter' || ev.key === ' ') {
        ev.preventDefault();
        ctrl.selectByIndex(ctrl.activeIdx, true);
      } else if (ev.key === 'Escape') {
        ev.preventDefault();
        ctrl.close(true);
      } else if (ev.key === 'Tab') {
        ctrl.close(false);
      }
    });

    customSelects.set(id, ctrl);
    if (options.length) ctrl.setOptions(options, value);
    return ctrl;
  }

  function setCustomSelectOptions(id, items, selectedValue) {
    const ctrl = customSelects.get(id);
    if (ctrl) ctrl.setOptions(items, selectedValue);
  }

  function setCustomSelectValue(id, value) {
    const ctrl = customSelects.get(id);
    if (ctrl && ctrl.value !== String(value ?? '')) {
      ctrl.setValue(value);
    }
  }

  function fmtSec(ms) {
    if (!ms || ms <= 0) return '0.0s';
    if (ms >= 60000) return `${(ms / 60000).toFixed(1)}m`;
    return `${(ms / 1000).toFixed(1)}s`;
  }

  const CURRENCY_SYMBOLS = {
    USD: '$',
    CNY: '¥',
    JPY: '¥',
    EUR: '€',
    GBP: '£',
    HKD: 'HK$',
    SGD: 'S$',
    KRW: '₩',
  };

  function fmtTokens(n) {
    const v = Number(n || 0);
    if (v >= 1_000_000_000) return `${(v / 1_000_000_000).toFixed(2)}B`;
    if (v >= 1_000_000) return `${(v / 1_000_000).toFixed(2)}M`;
    if (v >= 1_000) return `${(v / 1_000).toFixed(1)}k`;
    return String(Math.round(v));
  }

  function fmtCurrency(amount, currency = 'USD') {
    const code = String(currency || 'USD').toUpperCase();
    const sym = CURRENCY_SYMBOLS[code] || `${code} `;
    const val = Number(amount || 0);
    if (!Number.isFinite(val) || val <= 0) {
      return code === 'JPY' || code === 'KRW' ? `${sym}0` : `${sym}0.00`;
    }
    const zeroDec = code === 'JPY' || code === 'KRW';
    const digits = zeroDec ? (val < 10 ? 1 : 0) : val < 0.01 ? 3 : 2;
    const formatted = val.toLocaleString('en-US', {
      minimumFractionDigits: digits,
      maximumFractionDigits: digits,
    });
    return `${sym}${formatted}`;
  }

  function fmtRelTime(tsMs) {
    if (!tsMs) return '';
    const diffSec = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
    try {
      const rtf = new Intl.RelativeTimeFormat(window.i18next?.language || 'en', {
        numeric: 'auto',
        style: 'narrow',
      });
      if (diffSec < 60) return rtf.format(-diffSec, 'second');
      if (diffSec < 3600) return rtf.format(-Math.floor(diffSec / 60), 'minute');
      return rtf.format(-Math.floor(diffSec / 3600), 'hour');
    } catch {
      if (diffSec < 60) return `${diffSec}s`;
      if (diffSec < 3600) return `${Math.floor(diffSec / 60)}m`;
      return `${Math.floor(diffSec / 3600)}h`;
    }
  }

  function escapeHtml(s) {
    return String(s ?? '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function renderBreakdown(container, rows) {
    if (!container) return;
    container.innerHTML = rows
      .map(
        (r) => `
        <div class="bd-row">
          <span class="bd-key"><i class="bd-swatch" style="background:${r.color}"></i><span>${escapeHtml(r.label)}</span></span>
          <span class="bd-val">${escapeHtml(r.value)}</span>
        </div>`
      )
      .join('');
  }

  async function copyTextReliable(text) {
    try {
      const r = await apiFetch('/api/clipboard', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ text }),
      }).then((x) => x.json());
      if (r?.ok) return true;
    } catch {
      // fall through
    }
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch {
      // fall through
    }
    try {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.setAttribute('readonly', '');
      ta.style.cssText = 'position:fixed;top:-9999px;left:-9999px;opacity:0;';
      document.body.appendChild(ta);
      ta.focus();
      ta.select();
      const ok = document.execCommand('copy');
      ta.remove();
      if (ok) return true;
    } catch {
      // ignore
    }
    return false;
  }

  root.api = {
    $,
    t,
    apiFetch,
    isDark,
    palette,
    initThemeSync,
    showToast,
    setTip,
    initCustomTooltips,
    initCustomSelect,
    setCustomSelectOptions,
    setCustomSelectValue,
    fmtSec,
    fmtTokens,
    fmtCurrency,
    fmtRelTime,
    escapeHtml,
    renderBreakdown,
    copyTextReliable,
  };
})();
