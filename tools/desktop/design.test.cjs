// Run with node --test tools/desktop/design.test.cjs. No server, npm packages,
// saved profile or desktop permissions are needed. All input targets the fixture.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const { delimiter, join } = require('node:path');
const { test } = require('node:test');
const { pathToFileURL } = require('node:url');

function browser() {
  const paths = [
    '/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge',
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/Applications/Chromium.app/Contents/MacOS/Chromium',
  ];
  for (const root of [process.env.ProgramFiles, process.env['ProgramFiles(x86)'], process.env.LOCALAPPDATA]) {
    if (root) paths.push(join(root, 'Microsoft/Edge/Application/msedge.exe'), join(root, 'Google/Chrome/Application/chrome.exe'));
  }
  for (const dir of process.env.PATH.split(delimiter)) {
    for (const name of ['chromium', 'chromium-browser', 'google-chrome', 'microsoft-edge']) paths.push(join(dir, name));
  }
  return process.env.CRISP_DESIGN_BROWSER || paths.find(p => existsSync(p));
}

// Executed in a temporary HTML document. An iframe gives us real CSS layout even
// below the browser's minimum window width. Use the viewer, just like a reviewer.
function exercise(html) {
  if (document.querySelector('[data-act=recordAudio]') || document.querySelector('.launch').textContent.includes('MP4')) {
    throw new Error('unsupported platform offered an MP4 or audio control');
  }
  history.replaceState(null, '', '#prefs/hotkeys');
  window.dispatchEvent(new Event('hashchange'));
  if (!document.querySelector('.binding') || document.querySelector('[data-command="capture.record-audio"]')) {
    throw new Error('unexpected shortcut list on unsupported platform');
  }
  const originalURL = location.href;
  for (const page of ['prefs/hotkeys', 'history', 'welcome', 'home', 'grid']) {
    history.replaceState(null, '', '?platform=linux&button-layout=close,minimize,maximize:#' + page);
    window.dispatchEvent(new Event('hashchange'));
    const bounds = document.querySelector('#stage').getBoundingClientRect();
    const left = document.querySelector('.window-controls .caption-close')?.getBoundingClientRect();
    const search = document.querySelector('.prefs:not(.setup) .rail .search')?.getBoundingClientRect();
    if (!left || Math.abs(left.left - bounds.left - 12) > 1 ||
        Math.abs(left.top - bounds.top - 12) > 1 || (search && search.top < left.bottom)) {
      throw new Error('misplaced left controls on ' + page + ' ' + JSON.stringify([bounds, left, search]));
    }
  }
  // Exercise Linux with an empty model directory. Dismissing OCR must never
  // install a model, recognize the image or choose an online service.
  function visitLinux(hash) {
    history.replaceState(null, '', '#' + hash);
    window.dispatchEvent(new Event('hashchange'));
  }
  const first = act => document.querySelector(`#stage [data-act="${act}"]`);
  visitLinux('prefs/language');
  if (!first('installPack:ocr') || !document.querySelector('#stage').textContent.includes('可在下方或首次识别时安装')) {
    throw new Error('missing Linux OCR must show how to install it');
  }
  visitLinux('cap/ocr');
  if (!first('firstOcr:ocr') || !document.querySelector('.dialog').textContent.includes('20.5 MiB')) {
    throw new Error('missing first-use OCR disclosure on Linux');
  }
  first('dismiss').click();
  if (document.querySelector('.sheet-view')) throw new Error('cancel triggered recognition');
  visitLinux('pin/image');
  first('popup:pinText').click();
  if (!first('firstOcr:pinOCR')) throw new Error('pin did not offer local OCR');
  first('dismiss').click();
  visitLinux('cap/qr');
  if (!first('copy:二维码内容') || document.querySelector('.dialog')) throw new Error('QR requires OCR');
  visitLinux('cap/globe');
  first('firstOcr:globe').click();
  if (!first('firstOnline:globe')) throw new Error('installing OCR bypassed translation consent');
  first('dismiss').click();
  visitLinux('prefs/language');
  if (first('installPack:ocr') || !first('installPack:en-zh') || first('popup:service').dataset.value !== 'ask') {
    throw new Error('resuming OCR changed translation preferences');
  }
  visitLinux('cap/ocr');
  if (!document.querySelector('.sheet-view') || document.querySelector('.dialog')) throw new Error('OCR prompted twice');
  // The outer document and iframe start with independent service choices.
  // Confirm online from a pin here, then test offline in the iframe.
  history.replaceState(null, '', '#pin/ocr');
  window.dispatchEvent(new Event('hashchange'));
  for (const act of ['popup:pinText', 'translatePin', 'firstOnline:translatePin']) {
    document.querySelector(`#stage [data-act="${act}"]`).click();
  }
  if (!document.querySelector('.pin-translation') || document.querySelector('.dialog')) {
    throw new Error('confirming Bilibili did not resume the pin translation');
  }
  history.replaceState(null, '', '#prefs/language');
  window.dispatchEvent(new Event('hashchange'));
  if (document.querySelector('[data-act="popup:service"]').dataset.value !== 'bilibili') {
    throw new Error('the confirmed Bilibili choice was not saved');
  }
  history.replaceState(null, '', originalURL);
  const frame = document.createElement('iframe');
  frame.style.border = '0';
  frame.width = 920;
  frame.height = 800;
  document.body.append(frame);
  const w = frame.contentWindow;
  const doc = w.document;
  const errors = [];
  doc.open();
  w.addEventListener('error', e => errors.push(e.message));
  doc.write(html);
  doc.close();
  const find = selector => doc.querySelector(selector);
  const all = selector => [...doc.querySelectorAll(selector)];
  const action = act => find(`#stage [data-act="${act}"]`);
  const binding = id => find(`.binding[data-command="${id}"]`);
  const stage = () => find('#stage').dataset.page;
  const notice = () => find('.toast').textContent;
  const shortcutProblem = () => find('.key-explanation.warn')?.textContent || '';
  const bounds = el => {
    const { x, y, width, height } = el.getBoundingClientRect();
    return [x, y, width, height].join(',');
  };
  function showsHint(el, delay) {
    // Run the prototype's delayed tooltip handler without wall-clock sleeps.
    const later = w.setTimeout;
    const dispatch = type => el.dispatchEvent(new w.PointerEvent(type, { bubbles: true, pointerType: 'mouse' }));
    try {
      let wait;
      w.setTimeout = (show, ms) => { wait = ms; show(); return 0; };
      dispatch('pointerover');
      if (delay !== undefined) check(wait === delay, 'incorrect tooltip delay ' + wait);
      return !find('#tip').hidden;
    } finally {
      dispatch('pointerout');
      w.setTimeout = later;
    }
  }
  function checkMenuFocus() {
    click('popup:keymap');
    const first = action('toggle:global');
    first.dispatchEvent(new w.PointerEvent('pointermove', { bubbles: true, pointerType: 'mouse' }));
    const active = () => all('.menu .menu-item[data-active]').map(b => b.dataset.act).join();
    check(active() === 'toggle:global', 'pointer did not select the first menu item');
    press('ArrowDown');
    check(active() === 'resetKeys:global', 'Down must advance from the hovered item');
    press('ArrowUp');
    check(active() === 'toggle:global', 'menu must have one active row');
    press('Escape');
    check(!find('.menu'), 'Esc closes the menu');
  }
  function checkFirstTranslation() {
    open('prefs/language');
    const service = () => action('popup:service').dataset.value;
    check(service() === 'ask' && find('.translation-settings').textContent.includes('推荐 B 站免费翻译'),
      'new users must get a recommendation without a saved service');
    click('popup:service');
    click('chooseService:bilibili');
    click('service:discard');
    check(service() === 'ask', 'discard leaves the decision open');
    open('cap/globe');
    check(find('.dialog').textContent.includes('截图留在本机') && action('firstOnline:globe').classList.contains('primary'),
      'the first translation must disclose the service');
    press('Escape');
    check(!find('.dialog') && !find('.sheet-view'), 'escape cancels without translating');
    open('pin/ocr');
    click('popup:pinText');
    click('translatePin');
    check(action('firstOffline:translatePin'), 'a pin uses the same first-use choice');
    click('dismiss');
    check(!find('.pin-translation'), 'cancel should keep the original pin');
    open('cap/globe');
    click('firstOffline:globe');
    check(find('.sheet-view') && !find('.dialog'), 'choosing offline resumes the pending request');
    open('cap/globe');
    check(find('.sheet-view') && !find('.dialog'), 'the choice is remembered');
    open('prefs/language');
    check(service() === 'auto', 'always offline should remain selected');
  }
  function checkTranslation(platform) {
    const current = () => (action('popup:protocol') || action('popup:service')).dataset.value;
    const service = provider => {
      if (['auto', 'apple', 'bilibili', 'firefox', 'bergamot'].includes(provider)) {
        click('popup:service');
        check(action('chooseService:firefox').textContent.includes('Bergamot 中英互译') &&
          action('chooseService:bergamot').textContent.includes('自备离线包'),
          'managed and user-supplied offline packs should be distinct');
        click('chooseService:' + provider);
      } else {
        if (!action('popup:protocol')) {
          click('popup:service');
          click('chooseService:custom');
        }
        click('popup:protocol');
        check(action('chooseProtocol:messages').textContent.includes('消息对话') &&
          action('chooseProtocol:messages').querySelector('.sub').textContent.includes('/messages'), 'protocol needs a name and a quieter path');
        click('chooseProtocol:' + provider);
      }
      check(!find('.menu') && current() === provider, 'selection did not close the menu');
    };
    const field = name => '[data-provider-field="' + name + '"]';
    const content = () => find('.translation-settings').textContent;
    check(current() === 'auto' && !find(field('url')) && !action('service:save'), 'automatic provider shows irrelevant controls');
    click('popup:service');
    check(!!action('chooseService:apple') === (platform === 'macos'), 'unsupported provider offered');
    check(!find('.menu').textContent.includes('/'), 'API paths must stay out of the service picker');
    press('Escape');
    check(content().includes(platform === 'macos' ? 'Apple Vision' : '离线模型未安装'), 'incorrect local service');
    service('bilibili');
    check(content().includes('待译文字会发送给哔哩哔哩') && !find(field('key')) &&
      !find(field('url')) && !action('service:save').disabled, 'public translation needs disclosure but no credentials');
    click('service:discard');
    check(current() === 'auto', 'discarding public translation must keep offline default');
    service('bilibili');
    click('service:save');
    check(content().includes('Index-Translate-9B') && content().includes('可选离线模型') &&
      action('installPack:ocr') && action('installPack:en-zh'), 'online translation installed a local pack');
    service('firefox');
    click('service:save');
    check(content().includes('尚未安装翻译模型') && action('installPack:en-zh'), 'service selection started a download');
    click('service:reset');
    click('service:save');
    service('responses');
    check(find(field('model')) && find(field('url')) && find(field('key')).type === 'password' &&
      !find(field('env')) && !find(field('path')) && !find(field('pack')), 'single API key field');
    check(action('service:save').disabled, 'empty remote service must not save');
    input(field('key'), 'demo-old-key');
    input(field('url'), 'https://example.test/gateway/v1/');
    check(!find(field('key')).value && content().includes('/gateway/v1/responses'), 'incorrect composed URL or reused secret');
    click('popup:models');
    check(find('.menu').textContent.includes('请先填写 API 密钥')&&!action('pickModel:0'), 'unauthenticated model request');
    press('Escape');
    input(field('key'), 'demo-hidden-key');
    click('popup:models');
    input('#modelQuery','gpt-4O');
    check(action('pickModel:3')&&!action('pickModel:0'), 'model query');
    input('#modelQuery','unknown');
    check(find('.menu').textContent.includes('没有匹配的模型'), 'empty model filter');
    click('refreshModels');
    check(action('pickModel:0')&&find('#modelQuery').value==='', 'reload models');
    click('pickModel:3');
    check(find(field('model')).value==='gpt-4o-mini'&&!find('.menu')&&!action('service:save').disabled&&
      find(field('key')).value==='demo-hidden-key'&&!action('service:removeKey'), 'model choice must only change draft');
    click('popup:models');
    check(find('.menu .results .menu-item')===action('pickModel:3'),'current model must be visible first');
    input('#modelQuery','team/translate-fast');
    press('Enter');
    check(!find('.menu')&&find(field('model')).value==='team/translate-fast','keyboard choice');
    input(field('model'), 'demo-model');
    click('service:refresh');
    check(find(field('key')).value && !find('.translation-settings').outerHTML.includes('demo-hidden-key'), 'secret was published or lost');
    service('messages');
    check(!find(field('key')).value && content().includes('/gateway/v1/messages'), 'switch protocol');
    input(field('url'), 'https://example.test/gateway/v1/messages/');
    check(!content().includes('/messages/messages'), 'duplicate API path');
    input(field('model'), 'demo-model');
    input(field('key'), 'demo-rotate');
    click('service:save');
    check(!find(field('key')).value && action('service:removeKey'), 'saved key must not be returned');
    click('popup:models');
    check(action('pickModel:0').textContent.includes('claude')&&!find('#modelQuery').value,'saved credentials with wrong/stale model list');
    press('Escape');
    check(!action('service:save')&&find(field('model')).value==='demo-model','opening list changed saved model');
    click('service:removeKey');
    click('service:discard');
    check(action('service:removeKey'), 'should keep the key on discard');
    click('service:removeKey');
    click('service:save');
    check(!action('service:removeKey'), 'failed to clear key');
    service('openai');
    check(content().includes('/gateway/v1/chat/completions') && !find(field('key')).value, 'chat completion routing');
    click('service:discard');
    check(current() === 'messages' && !action('service:save'), 'discard failed');
    service('bergamot');
    check(find(field('pack')) && !find(field('env')) && !find(field('model')), 'offline pack fields');
    service('deepl');
    check(!find(field('model')) && !find(field('pack')) && find(field('key'))&&!action('popup:models'), 'translate route fields');
    service('ollama');
    check(find(field('url')) && find(field('model')) && !find(field('env')), 'Ollama form');
    input(field('url'), 'http://127.0.0.1:11434');
    click('popup:models');click('pickModel:1');
    check(find(field('model')).value==='llama3.2:latest','Ollama tag choice');
    click('service:save');
    check(content().includes('11434/api/chat') && !action('service:save'), 'saved state');
    click('service:reset');
    click('service:discard');
    check(current() === 'ollama', 'reset should wait for Save');
    click('service:reset');
    click('service:save');
    check(current() === 'auto' && !action('service:save'), 'restore defaults');
  }
  function checkSettingsSearch() {
    const nav = () => all('.rail nav [data-act]').map(b => b.dataset.act).join();
    const before = nav();
    input('#stQuery', '开机自启');
    check(action('toggle:autostart').getAttribute('aria-checked') === 'false', 'login defaults off');
    click('toggle:autostart');
    check(action('toggle:autostart').getAttribute('aria-checked') === 'true', 'login can be enabled');
    click('toggle:autostart');
    input('#stQuery', '启动时');
    check(nav() === before && !find('.rail [aria-current]'), 'search changed the settings rail');
    const states = () => all('.results [data-act="toggle:startListen"]').map(b => b.getAttribute('aria-checked'));
    const initial = states();
    check(initial.length === 2 && initial[0] !== initial[1], 'search must group results by owning page');
    click('toggle:startListen');
    check(states().join() === initial.reverse().join(), 'startup fields must edit the same value');
    click('toggle:startListen');
    find('#stQuery').focus();
    press('Escape');
    check(!find('.results') && action('section:general').hasAttribute('aria-current'), 'restore the previous page');
    input('#stQuery', 'no-results-9732');
    check(action('clear:stQuery') && nav() === before, 'empty results must keep navigation');
    click('clear:stQuery');
    input('#stQuery', '宣纸');
    check(all('.results .theme-grid button').length === 4, 'search must expose theme previews');
    click('skin:rice');
    check(action('skin:rice').getAttribute('aria-pressed') === 'true', 'theme did not apply through search');
    click('skin:day');
    input('#stQuery', '保存 PNG');
    click('matchingCommands');
    check(find('#keyQuery').value === '保存 PNG' && binding('capture.action:save') &&
      !binding('global.page:cap'), 'settings search must pass the query to shortcuts');
    input('#keyQuery', '');
    click('section:general');
  }
  function checkControls() {
    open('prefs/about');
    const product = find('.about-mark').getBoundingClientRect();
    const version = action('copy:版本号');
    const copy = version.getBoundingClientRect();
    check(product.height === 164 && copy.height === 24 && Math.abs(copy.left + copy.right - product.left - product.right) < 2,
      'version should be centered below the product name');
    check(!showsHint(version) && !find('.about-mark [title]'), 'version must not repeat in a tooltip');
    open('prefs/appearance');
    click('mode:auto');
    const widths = ['auto', 'light', 'dark'].map(id => action('mode:' + id).offsetWidth);
    check(widths.join() === '68,44,44', 'display mode slot widths ' + widths);
    action('mode:auto').focus();
    press('ArrowRight');
    const selected = action('mode:light');
    check(selected === doc.activeElement && selected.getAttribute('aria-pressed') === 'true' &&
      action('mode:auto').tabIndex === -1, 'segmented control must retain one keyboard stop');
    const reduced = w.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const mark = selected.querySelector('.mark');
    check(mark && w.getComputedStyle(mark).pointerEvents === 'none', 'selection intercepts pointer input');
    if (!reduced) {
      const effect = mark.getAnimations()[0]?.effect;
      check(effect?.getTiming().duration === 150, 'mode transition duration');
      const frames = effect.getKeyframes();
      check(frames[0].width === '68px' && frames[1].width === '44px' &&
        parseFloat(frames[0].left) < 0 && frames[1].left === '0px', 'mode transition needs translation and width');
    }
    press('End');
    check(action('mode:dark') === doc.activeElement, 'End should select dark mode');
    press('Home');
    check(action('mode:auto') === doc.activeElement, 'Home should select system mode');
    open('prefs/general');
    const pause = () => action('toggle:startListen');
    const before = pause().getAttribute('aria-checked');
    check(pause().offsetWidth === 32 && pause().offsetHeight === 18 && !showsHint(pause()), 'switch geometry or hint');
    click('toggle:startListen');
    check(pause().getAttribute('aria-checked') !== before, 'switch did not change state');
    if (!reduced) {
      const motions = pause().getAnimations({ subtree: true }).filter(a => a.effect.getTiming().duration === 150);
      check(motions.length === 2, 'both the thumb and accent must move on re-render');
    }
    click('toggle:startListen');
  }
  function checkShortcutRow() {
    const row = find('.binding'), group = row.closest('.group').getBoundingClientRect();
    const { left, right, top, height } = row.getBoundingClientRect();
    check(left === group.left && right === group.right && height === 34, 'shortcut fill must span the group');
    const divider = w.getComputedStyle(row.nextElementSibling, '::before');
    check(divider.left === '14px' && divider.right === '14px' && divider.height === '1px',
      'only the divider and content are inset');
    check(right - row.querySelector('kbd').getBoundingClientRect().right === 14, 'keycap inset');
    check(!showsHint(find('.rail [aria-current] span')) && !showsHint(action('popup:keymap')) &&
      !showsHint(row.querySelector('kbd')), 'visible settings labels should not repeat in a tooltip');
    for (const x of [left + 2, right - 2]) {
      const hit = doc.elementFromPoint(x, top + height / 2);
      check(hit?.closest('.binding')?.dataset.command === row.dataset.command, 'dead area at shortcut edge');
      hit.click();
      const editing = find('.binding[aria-pressed=true]');
      all('.binding,.key-edit').forEach(node => node.getAnimations().forEach(a => a.finish()));
      check(editing?.dataset.command === row.dataset.command && editing.getBoundingClientRect().height === 108 &&
        editing.getBoundingClientRect().top === top && editing.querySelector('.binding-line').getBoundingClientRect().height === height,
        'edge click expands only the row body below the original title');
      const field = editing.querySelector('.recording');
      check(field.getBoundingClientRect().height === 26 && action('keySave') && action('keyCancel') &&
        action('keyRemove:0') && editing.querySelector('.key-explanation'), 'missing editor controls');
      press('Escape');
      all('.binding').forEach(node => node.getAnimations().forEach(a => a.finish()));
      check(!find('.binding[aria-pressed=true]') && doc.activeElement === find('#keyQuery'), 'Esc leaves recording');
    }
  }
  const check = (ok, message) => {
    if (errors.length) throw new Error(errors.join('\n'));
    if (!ok) throw new Error(`${stage()} at ${w.innerWidth}px — ${message}`);
  };
  function open(hash) {
    w.location.hash = hash;
    w.dispatchEvent(new w.Event('hashchange'));
    check(stage() === hash.split('/')[0], 'open ' + hash);
  }
  function click(act) {
    const button = action(act) || find(`#viewer [data-act="${act}"]`);
    check(button && !button.disabled, 'missing or disabled ' + act);
    button.click();
  }
  function input(selector, value, event = 'input') {
    const field = find(selector);
    check(field, 'missing ' + selector);
    field.focus();
    field.value = value;
    field.dispatchEvent(new w.Event(event, { bubbles: true }));
  }
  const choose = (name, value) => input(`[data-select="${name}"]`, value, 'change');
  const press = (key, options = {}) => doc.activeElement.dispatchEvent(
    new w.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options }),
  );
  function bind(id, key, options) {
    check(binding(id), 'no command ' + id);
    binding(id).click();
    press(key, options);
  }
  function assign(scope, names) {
    open('prefs/hotkeys');
    names.split(' ').forEach((name, i) => {
      binding(scope + '.' + name).click();
      while (action('keyRemove:0')) click('keyRemove:0');
      press('F' + (i + 1));
      click('keySave');
      check(binding(scope + '.' + name).querySelector('kbd')?.textContent === 'F' + (i + 1), 'assign ' + name);
    });
  }
  const selected = () => find('.grid-side .selected')?.dataset.item;
  const pinned = () => find('.pinned').dataset.preview;
  const audioOn = () => action('recordAudio')?.getAttribute('aria-pressed') === 'true';
  function inside(selector) {
    const bounds = find('#stage').getBoundingClientRect();
    const controls = all(selector);
    check(controls.length, 'no controls for ' + selector);
    for (const el of controls) {
      const r = el.getBoundingClientRect();
      check(r.width && r.left >= bounds.left - 1 && r.right <= bounds.right + 1 &&
        r.top >= bounds.top - 1 && r.bottom <= bounds.bottom + 1, 'clipped ' + (el.dataset.act || selector));
    }
  }
  function checkCaptions(platform) {
    const buttons = all('#stage .window-controls>*');
    if (platform === 'macos') {
      check(!buttons.length, 'macOS has duplicate controls');
      return;
    }
    check(buttons.length === 3, platform + ' caption count');
    inside('.window-controls>*');
    const panel = find('#stage').getBoundingClientRect();
    for (const [i, button] of buttons.entries()) {
      const r = button.getBoundingClientRect();
      check(r.width === 28 && r.height === 28 && Math.abs(panel.right - r.right - (72 - 30*i)) < 1 &&
        Math.abs(r.top - panel.top - 12) < 1, platform + ' caption ' + i + ' at ' +
        [panel.right - r.right, r.top - panel.top, r.width, r.height]);
    }
    const search = find('.pref-head .right-search');
    if (search) check(search.getBoundingClientRect().right <= buttons[0].getBoundingClientRect().left,
      platform + ' captions cover search');
    const rail = find('.prefs:not(.setup) .rail .search');
    if (rail) check(Math.abs(rail.getBoundingClientRect().top - panel.top - 12) < 1,
      'sidebar search does not align with caption');
  }
  function drag(selector, end) {
    const target = find(selector);
    const a = target.getBoundingClientRect(), b = find(end).getBoundingClientRect();
    for (const [event, box, offset] of [['pointerdown', a, .4], ['pointermove', b, .6], ['pointerup', b, .6]]) {
      target.dispatchEvent(new w.PointerEvent(event, {
        bubbles: true, clientX: box.left + box.width * offset, clientY: box.top + box.height * offset,
      }));
    }
  }

  function checkSnap() {
    const pointer = (type, x = 90, y = 215) => {
      const frame = find('.selecting');
      const b = frame.getBoundingClientRect();
      frame.dispatchEvent(new w.PointerEvent(type, {
        bubbles: true, clientX: b.left + x * b.width / 900, clientY: b.top + y * b.height / 580,
      }));
    };
    open('cap');
    const sample = find('.crop .ink').innerHTML;
    const badge = () => find('.selecting .crop:not([hidden]) .badge')?.textContent;
    const preview = () => badge()?.split(' · ')[0];
    const hover = () => pointer('pointermove');
    open('prefs/capture');
    check(action('snapMode:smart').classList.contains('chosen'), 'Smart by default');
    input('#stQuery', 'auto snap');
    click('snapMode:window');
    click('clear:stQuery');
    check(action('snapMode:window').classList.contains('chosen'), 'search updates capture preferences');
    open('home');
    click('page:cap');
    hover();
    press('Tab');
    check(badge() === '1800 × 1160' && !find('.toolbar'), 'window only');
    press('u');
    check(!preview(), 'temporarily disable snapping');
    press('u');
    check(preview() === '1800 × 1160', 'restore Windows only');
    open('prefs/capture');
    click('snapMode:off');
    open('cap/snap');
    hover();
    pointer('pointerdown');
    pointer('pointerup');
    check(!preview() && find('.selecting'), 'Off ignores clicks');
    press('u');
    check(preview() === '374 × 998', 'visible panel without Accessibility');
    open('cap/snap');
    hover();
    check(!preview(), 'temporary override escaped capture');
    open('prefs/capture');
    click('snapMode:smart');
    open('prefs/permissions');
    click('permit:access');
    click('allow:access');
    for (const platform of ['macos', 'windows', 'linux']) {
      click('platform:' + platform);
      open('cap/snap');
      hover();
      check(badge() === '344 × 54 · 1/3 · Tab', 'system file row ' + platform);
      press('Tab');
      hover();
      check(badge() === '374 × 998 · 2/3 · Tab', 'pixel panel ' + platform);
      press('Tab');
      check(preview() === '1800 × 1160', 'parent window');
      press('Tab', { shiftKey: true });
      check(preview() === '374 × 998', 'previous layer');
      pointer('pointerdown');
      pointer('pointerup');
      check(find('.crop .badge').textContent.includes('374 × 998') && find('.toolbar'), 'click commits layer');
      open('cap/snap');
      pointer('pointerdown', 600, 380);
      pointer('pointermove', 300, 120);
      pointer('pointerup', 300, 120);
      check(find('.crop .badge').textContent.includes('600 × 520') && find('.ink'), 'manual drag overrides snap');
    }
    click('platform:macos');
    open('cap');
    check(find('.crop .ink').innerHTML === sample, 'fresh captures replaced editor sample');
    open('prefs/hotkeys');
    check(binding('capture.toggle-snap').querySelector('kbd').textContent === 'U', 'toggle binding');
    binding('capture.toggle-snap').click();
    click('keyRemove:0');
    press('F16');
    click('keySave');
    open('cap/snap');
    hover();
    press('u');
    check(preview(), 'old toggle key still active');
    press('F16');
    check(!preview(), 'reassigned toggle key ignored');
  }

  function checkRedaction() {
    click('tool:shield');
    const masks = () => all('.crop .ink [data-mask="solid"]');
    check(!masks().length && !find('.sheet-view'), 'selecting Redact must not start recognition');
    check(action('mask:#000000').getAttribute('aria-pressed') === 'true', 'default solid black');
    check(all('.mask-options [data-act^="tool:"]').length === 3, 'all mask modes are reachable');
    inside('.mask-options button');
    click('mask:#ffffff');
    drag('.crop', '.crop');
    check(masks().length === 1 && masks()[0].getAttribute('fill') === '#ffffff', 'white manual mask');
    click('maskEntry');
    input('#maskHex', '33445500');
    press('Enter');
    check(action('applyMask')?.disabled, 'opacity cannot be entered');
    press('Escape');
    check(!find('#maskHex') && stage() === 'cap', 'Escape only closes custom color');
    click('maskEntry');
    input('#maskHex', '#1A7bCE');
    press('Enter');
    check(!find('#maskHex'), 'apply hex with Enter');
    click('tool:mosaic');
    check(action('weight:3') && !action('maskEntry'), 'mosaic size control');
    click('tool:blur');
    click('tool:shield');
    click('action:shield');
    const batch = all('.crop [data-mask-batch] rect');
    check(batch.length === 2 && batch.every(node => node.getAttribute('fill') === '#1a7bce'), 'mask group uses chosen color');
    check(notice().includes('2') && masks().length === 3, 'only automatic hits counted');
    click('undo');
    check(masks().length === 1 && !find('[data-mask-batch]'), 'one undo keeps manual mask');
    click('redo');
    check(masks().length === 3, 'one redo restores complete scan');
    click('undo');
    click('undo');
    click('tool:rect');
  }

  click('platform:macos');
  open('prefs/permissions');
  click('toggle:screen');
  open('prefs/general');
  const rail = bounds(action('permit:screen'));
  click('permit:screen');
  click('dismiss');
  check(rail === bounds(action('permit:screen')) && !notice() && !action('popup:feedback'), 'permission prompt changed the sidebar');
  open('welcome');
  const recheck = bounds(action('refresh'));
  click('permit:screen');
  click('dismiss');
  click('refresh');
  check(action('permit:screen') && !action('permit:access') && !notice() && !action('popup:feedback'), 'cancel or recheck granted access');
  click('permit:screen');
  click('allow:screen');
  check(!action('permit:screen') && !action('permit:access'), 'screen grant changed accessibility');
  check(recheck === bounds(action('refresh')) && !notice(), 'grant moved the setup controls');
  open('prefs/permissions');
  const diagnostics = bounds(find('.service'));
  click('refresh');
  check(!notice() && !action('popup:feedback') && diagnostics === bounds(find('.service')) &&
    find('.service').textContent.includes('屏幕截取可用') &&
    find('.service').textContent.includes('控件吸附（可选）未开启') && action('permit:access'), 'diagnostics disagrees with setup');
  for (const platform of ['windows', 'linux']) {
    click('platform:' + platform);
    open('welcome');
    check(!action('permit:access') && !find('#stage').textContent.includes('辅助功能'), 'unneeded permission in setup ' + platform);
    open('prefs/permissions');
    check(!action('permit:screen') && !action('permit:access'), 'unsupported permission buttons ' + platform);
  }
  click('platform:macos');
  open('prefs/hotkeys');
  check(!binding('capture.record-audio'), 'no system audio shortcut without hardware support');
  open('record/mp4');
  open('prefs/hotkeys');
  const ids = all('.binding').map(b => b.dataset.command);
  check(new Set(ids).size === ids.length, 'unique command ids');
  check(ids.filter(id => /^history\.(copy|plain)-\d$/.test(id)).length === 18, 'numbered shortcuts');
  for (const id of ['capture.record-audio', 'capture.record-start']) {
    check(binding(id).closest('.section').querySelector('h3').textContent === '录屏', 'recording group');
    check(binding(id).textContent.includes('选区控制栏'), 'selection scope');
  }
  input('#keyQuery', '工作区');
  check(all('.binding').length === 3, 'command search');
  const beforeConflict = bounds(binding('pin.workspace-save').querySelector('.binding-line'));
  bind('pin.workspace-save', 'q');
  check(shortcutProblem().includes('修饰键') && !notice() &&
    beforeConflict === bounds(binding('pin.workspace-save').querySelector('.binding-line')), 'invalid input moved the command name');
  press('Escape');
  input('#keyQuery', '');
  bind('capture.record-start', 's', { metaKey: true });
  check(shortcutProblem().includes('保存 PNG') && !find('.menu') && !action('popup:feedback'),
    'a conflict belongs in the draft and cannot displace the scheme or create a popup');
  click('keyCancel');
  bind('history.sidebar', '1', { metaKey: true });
  check(shortcutProblem().includes('复制第 1 条'), 'numbered copy conflict');
  press('Escape');
  bind('history.sidebar', 'a', { metaKey: true, altKey: true });
  check(shortcutProblem().includes('区域截屏'), 'global conflict');
  click('keySave');
  check(!!find('.key-edit'), 'cannot silently reassign a system accelerator');
  press('Escape');
  bind('history.sidebar', '1', { metaKey: true });
  click('keySave');
  check(!binding('history.copy-1').querySelector('kbd'), 'remove conflicting chord on confirmed save');
  open('history');
  check(!find('.feed .entry kbd') || find('.feed .entry kbd').textContent === '⌘2', 'cleared row hint');
  press('1', { metaKey: true });
  check(find('.history.collapsed'), 'reassign cleared chord');
  open('prefs/hotkeys');
  const save = 'capture.action:save';
  frame.width = 640;
  frame.getBoundingClientRect();
  const modifiers = { metaKey:true, shiftKey:true, altKey:true };
  for (const n of [1, 3, 5, 7]) {
    binding(save).click();
    if (n === 1) click('keyRemove:0');
    press('F' + n, modifiers);
    press('F' + (n + 1), modifiers);
    click('keySave');
  }
  binding(save).click();
  all('.binding,.key-edit').forEach(node => node.getAnimations().forEach(a => a.finish()));
  const editing = binding(save);
  const rect = editing.getBoundingClientRect();
  const targets = [...editing.querySelectorAll('.key-remove,.key-actions button')];
  check(targets.length === 6, 'expected four removable aliases and two actions');
  let edge = rect.left;
  for (const button of targets) {
    const b = button.getBoundingClientRect();
    check(b.left >= edge && b.right <= rect.right && b.width >= 17 && b.bottom <= rect.bottom,
      'long shortcut hides ' + button.dataset.act);
    edge = b.right;
  }
  click('keyRemove:3');
  click('keyCancel');
  check(binding(save).querySelectorAll('kbd').length === 4, 'aborted removal changed aliases');
  binding(save).querySelector('[data-act^="keyReset:"]').click();
  frame.width = 920;
  frame.getBoundingClientRect();
  bind('global.page:cap', 'F20');
  check(find('.binding .recording').textContent === 'F20', 'extended keyboard recording');
  click('keyCancel');
  bind(save, 'F12', { isComposing: true });
  check(find('.binding .recording').textContent === '按下快捷键', 'ignore IME');
  press('F12');
  check(find('.binding .recording').textContent === 'F12', 'recorded draft');
  click('keyCancel');
  check(binding(save).querySelectorAll('kbd').length === 1, 'cancel must discard a new binding');
  bind(save, 'F12');
  press('F11');
  press('Enter');
  check(binding(save).querySelectorAll('kbd').length === 2 && binding(save).textContent.includes('已修改'), 'keep aliases on save');
  click('recordSearch');
  press('F12');
  check(find('.no-command'), 'one stroke cannot match half of a chord');
  press('F11');
  check(all('.binding').length === 1 && binding(save), 'exact key recording search');
  press('a', { altKey: true, metaKey: true });
  check(all('.binding').length === 1 && binding('global.page:cap'), 'restart key recording');
  press('Escape');
  open('cap');
  press('F12');
  check(!find('#pngName'), 'do not dispatch the first stroke alone');
  press('F11');
  check(find('#pngName'), 'two-stroke save');
  press('Escape');
  press('s', { metaKey:true });
  check(find('#pngName'), 'retained save alias');
  press('Escape');
  open('prefs/hotkeys');
  binding(save).querySelector('[data-act^="keyReset:"]').click();
  check(binding(save).querySelectorAll('kbd').length === 1 && !binding(save).textContent.includes('已修改'), 'per-row reset');
  binding(save).click();
  click('keyRemove:0');
  press('F12');
  click('keySave');
  open('cap');
  press('s', { metaKey: true });
  check(!find('#pngName'), 'old save key released');
  press('F12');
  check(find('#pngName'), 'changed save key');
  press('Escape');
  open('prefs/hotkeys');
  binding(save).click();
  click('keyRemove:0');
  click('keySave');
  check(!binding(save).querySelector('kbd'), 'clear binding');
  open('cap');
  press('F12');
  check(!find('.dialog'), 'cleared save key');
  checkRedaction();
  open('cap');
  click('popup:actions');
  click('action:qr');
  check(action('copy:二维码内容') && find('.sheet-view').textContent.includes('https://example.com/crisp'), 'scan a crop without opening the link');
  click('closePanel');
  open('pin');
  click('popup:pin');
  click('pinQR');
  check(action('copy:二维码内容'), 'scan a pin independently of OCR');
  press('Escape');
  open('prefs/hotkeys');
  click('popup:keymap');
  click('resetKeys:local');
  checkFirstTranslation();
  for (const platform of ['linux', 'windows', 'macos']) {
    click('platform:' + platform);
    for (const page of ['prefs/general', 'prefs/hotkeys', 'prefs/language', 'history', 'history/collapsed', 'home', 'welcome', 'grid']) {
      open(page);
      checkCaptions(platform);
      if (page === 'prefs/language') checkTranslation(platform);
      if (page === 'prefs/hotkeys') {
        checkShortcutRow();
        checkMenuFocus();
      }
      if (page === 'prefs/general') {
        check(showsHint(find('#viewer [data-tip]'), 500), 'icon hint positive control');
        checkControls();
        checkSettingsSearch();
      }
      if (page === 'home') {
        const tiles = all('.launch-tiles button').map(button => button.getBoundingClientRect());
        check(tiles.length === 4 && tiles[0].top === tiles[1].top &&
          tiles[0].left === tiles[2].left && tiles[3].top > tiles[1].top, 'launcher layout');
        check(!find('.recent') && all('.launch-tools button').length === 6, 'compact launcher');
        click('gallery:open');
        checkCaptions(platform);
        check(find('.recent-image') && !find('.launch-tiles'), 'open captures on demand');
        press('Escape');
        check(stage() === 'home' && action('gallery:open'), 'return to launcher');
        click('page:history');
        check(stage() === 'history', 'back to clipboard');
      }
      if (page === 'history') check(doc.activeElement === find('#query'), 'type to search on open');
    }
    open('cap');
    press('s', platform === 'macos' ? { metaKey: true } : { ctrlKey: true });
    check(find('#pngName'), 'default save ' + platform);
    const name = find('#pngName');
    check(doc.activeElement === name && name.selectionStart === 0 &&
      name.value.slice(name.selectionEnd) === '.png', 'type to replace only the filename stem');
    press('Escape');
    check(!find('#pngName') && stage() === 'cap', 'Escape retains the editor');
  }

  assign('capture', 'action:scroll action:record record-start record-audio');
  open('prefs/language');
  check(action('installPack:ocr') && action('installPack:en-zh'), 'download either local pack independently');
  click('installPack:ocr');
  check(!action('installPack:ocr') && action('installPack:en-zh'), 'installing OCR leaves translation optional');
  click('platform:windows');
  open('cap/globe');
  check(action('installAndTranslate:globe') && find('.dialog').textContent.includes('35.0 MiB'),
      'offer only the requested direction');
  press('Escape');
  check(!find('.sheet-view'), 'cancel keeps the original selection');
  open('prefs/language');
  check(action('installPack:en-zh') && action('installPack:zh-en') && action('popup:service').dataset.value === 'auto',
      'declining keeps offline and installs neither direction');
  open('pin/ocr');
  click('popup:pinText');
  click('translatePin');
  click('installAndTranslate:translatePin');
  check(find('.pin-translation') && !find('.dialog'), 'resume the pin after installing one direction');
  open('cap/globe');
  check(find('.sheet-view') && !find('.dialog'), 'already installed direction works without a second prompt');
  open('prefs/language');
  check(!action('installPack:en-zh') && action('installPack:zh-en'), 'opposite direction remains optional');
  click('installPack:zh-en');
  check(!action('installPack:zh-en'), 'install reverse direction independently');
  click('platform:macos');
  assign('record', 'pause stop');
  open('cap');
  press('F1');
  check(find('.stitch') && find('.launch').textContent.includes('手动滚动') &&
    !action('nextPart') && !action('prevPart'), 'selection goes directly to continuous manual scroll');
  const zone = find('.scroll-zone');
  const movedRows = () => Math.round(zone.scrollTop * 1200 / (zone.scrollHeight - zone.clientHeight));
  const previewHeight = () => find('.stitch .float .pic').viewBox.baseVal.height;
  zone.scrollTop = zone.clientHeight / 3;
  zone.dispatchEvent(new w.Event('scroll'));
  const captured = 400 + movedRows();
  check(captured > 530 && captured < 536 && previewHeight() === captured, 'partial scroll adds only visible rows');
  zone.scrollTop = 0;
  zone.dispatchEvent(new w.Event('scroll'));
  check(previewHeight() === captured, 'backtracking must not duplicate or remove rows');
  zone.scrollTop = zone.clientHeight / 2;
  const finalHeight = 400 + movedRows();
  press('F2');
  check(stage() === 'cap' && !find('.stitch') && !notice(), 'finish opens only the editor');
  check(find('#stage').textContent.includes('640 × ' + finalHeight), 'finish between ticks samples the last movement');
  open('record'); // Reset the preview's simulated MP4 capability.
  open('cap');
  press('F2');
  check(stage() === 'record', 'record still opens options');
  check(!find('.launch').textContent.includes('MP4') && !action('recordAudio'), 'ordinary build is silent');
  for (const platform of ['macos', 'windows']) {
    click('platform:' + platform);
    open('record/mp4');
    check(!action('recordAudio') && find('[data-select=recordFormat]').value === 'GIF', 'silent default');
    choose('recordFormat', 'H.264 MP4');
    check(action('recordAudio') && !audioOn(), 'default MP4 muted');
    press('F4');
    check(audioOn(), 'audio shortcut');
    choose('recordFormat', 'HEVC MP4');
    check(audioOn(), 'audio stays on between MP4 codecs');
    choose('recordFormat', 'APNG');
    press('F4');
    check(!action('recordAudio'), 'no audio for APNG');
    choose('recordFormat', 'HEVC MP4');
    check(!audioOn(), 'audio reset');
    click('recordAudio');
    choose('delay', '0s');
    press('F3');
    check(action('pauseRec'), 'record from launch bar');
    const region = find('.record-zone').getBoundingClientRect();
    check(find('.record-zone .badge').getBoundingClientRect().bottom <= region.top &&
      action('pauseRec').getBoundingClientRect().top >= region.bottom, 'controls outside recording');
    click('pauseRec');
    check(find('.record-state').getBoundingClientRect().bottom <= region.top, 'pause label outside recording');
    click('pauseRec');
    press('F2');
    check(find('.timeline') && find('.top').textContent.includes('含系统音频'), 'audio survives stop');
    check(all('[data-act^="format:"]').length === 2 && !action('format:GIF'), 'audio export MP4 only');
    click('format:H.264 MP4');
    press('Escape');
    check(find('.dialog'), 'confirm discard');
    press('Escape');
    click('videoSave');
    check(notice().includes('H.264 MP4') && notice().includes('系统音频'), 'audio export');
  }
  click('platform:linux');
  open('record/ffmpeg');
  check(!find('.launch').textContent.includes('HEVC'), 'Linux does not offer HEVC');
  choose('recordFormat', 'H.264 MP4');
  click('recordAudio');
  choose('delay', '0s');
  click('startRec');
  click('stopRec');
  check(all('[data-act^="format:"]').length === 1 && action('format:H.264 MP4'), 'Linux audio export keeps H.264');
  click('discard');
  click('discardNow');
  click('platform:macos');
  open('record/mp4');
  choose('recordFormat', 'HEVC MP4');
  choose('delay', '0s');
  click('startRec');
  click('stopRec');
  check(action('format:GIF') && action('format:WebP') && action('format:APNG'), 'silent trim offers animated formats');
  click('discard');
  click('discardNow');

  assign('history', 'tag-add tag-remove snippet-set snippet-remove root paste copy substring semantic');
  open('history');
  press('Backspace');
  press('Delete');
  check(!find('.dialog'), 'empty search owns editing keys');
  click('entry:1');
  press('F1');
  check(doc.activeElement.id === 'newTag', 'tag command focuses input');
  input('#newTag', '项目');
  press('F6');
  check(stage() === 'history' && doc.activeElement.id === 'newTag', 'no copy while naming');
  press('F1');
  const tag = 'tag:' + encodeURIComponent('项目');
  check(action(tag).classList.contains('on'), 'tag added');
  press('F2');
  check(!action(tag), 'tag removed');
  input('#newTag', '设计评审');
  press('F3');
  check(action('snippet-remove'), 'snippet set');
  press('F5');
  check(action('root').classList.contains('on'), 'moved to root');
  click('group:快捷片段');
  input('#query', '设计评审');
  press('Enter');
  check(stage() === 'history' && all('.snippet').length === 1, 'snippets respect remapped Enter');
  press('F7');
  check(stage() === 'history' && notice().includes('复制快捷片段'), 'copy snippet and stay');
  press('F6');
  check(stage() === '' && notice().includes('并关闭'), 'copy snippet and close');
  open('history/snippets');
  press('Enter', { shiftKey: true });
  check(stage() === '' && notice().includes('纯文本'), 'copy snippet as plain text');
  open('history/snippets');
  input('#query', '设计评审');
  press('F4');
  check(!find('.snippet') && notice().includes('原记录已保留'), 'remove only shortcut');
  open('history/search');
  check(action('substring') && action('semantic'), 'empty result alternatives');
  press('F8');
  check(find('.entry') && notice().includes('子串搜索'), 'substring search');
  input('#query', '性能统计');
  press('F9');
  check(find('.entry .title').textContent.includes('渲染耗时'), 'semantic example');
  input('#query', '不存在');
  click('group:' + encodeURIComponent('配色'));
  press('F9');
  check(action('substring') && !action('semantic'), 'grouped semantic search unavailable');
  open('prefs/hotkeys');
  click('popup:keymap');
  click('resetKeys:local');
  assign('history', 'ocr-next ocr-prev ocr-fit copy-ocr hex rgb hsl oklch');
  open('history/ocr');
  press('F2');
  check(action('ocrMatch:1').getAttribute('aria-pressed') === 'true', 'previous from fit selects last OCR span');
  press('F3');
  check(!find('.ocr-box.focused'), 'OCR fit');
  press('F1');
  check(action('ocrMatch:0').getAttribute('aria-pressed') === 'true', 'next from fit selects first OCR span');
  press('F4');
  check(notice().includes('OCR') && stage() === 'history', 'copy OCR and stay');
  open('history/color');
  press('F1');
  check(!find('.ocr-hits'), 'ignore OCR for colors');
  ['HEX','RGB','HSL','OKLCH'].forEach((format, i) => {
    press('F' + (i + 5));
    check(notice().includes(format) && stage() === 'history', 'copy ' + format);
  });
  press('Enter');
  check(notice().includes('原始色值'), 'color conversion is one-shot');

  assign('shelf', 'prev next move-left move-right copy collage select-all deselect');
  open('shelf');
  const order = () => all('.shelf-items [data-item]').map(x => x.dataset.item);
  const original = order().join();
  press('F4');
  check(order().join() === original, 'no multi-item reorder');
  press('F1');
  check(find('.shelf-peek pre') && action('page:grid').disabled, 'single text selection');
  press('F6');
  check(stage() === 'shelf', 'text cannot start a collage');
  press('F5');
  check(notice().includes('文本'), 'copy shelf text');
  press('F3');
  check(order().at(-2) === 'text0', 'move text left');
  press('F4');
  check(order().join() === original, 'move text right');
  press('F8');
  press('F2');
  check(find('.shelf-items .active').dataset.item === 'skyline', 'next from unselected');
  press('F7');
  check(all('.shelf-items .active').length === 4, 'select only images');
  click('shelfClear');
  press('F5');
  check(find('.dialog'), 'confirmation blocks shelf shortcuts');
  press('Escape');
  assign('collage', 'prev next remove split vertical-cuts');
  open('grid');
  check(all('.colors button').length === 7, 'collage presets');
  click('bg:#5285df');
  check(action('bg:#5285df').getAttribute('aria-pressed') === 'true' &&
    w.getComputedStyle(action('bg:#f89473')).backgroundColor === 'rgb(248, 148, 115)' &&
    w.getComputedStyle(action('bg:#5285df')).backgroundColor === 'rgb(82, 133, 223)',
    'swatch colors must not inherit the theme accent');
  click('bg:transparent');
  press('F3');
  check(all('.grid-side .item').length === 3, 'no implicit removal');
  click('gridSelect:skyline');
  press('F2');
  check(selected() === 'code', 'navigate from clicked image');
  press('F3');
  press('F3');
  check(!selected() && all('.grid-side .item').length === 2, 'no repeated removal');
  press('F1');
  check(selected() === 'chart', 'previous from unselected');
  press('F5');
  check(!action('vertical-cuts'), 'cut direction scoped to split mode');
  press('F4');
  check(action('vertical-cuts').getAttribute('aria-checked') === 'false', 'horizontal cuts by default');
  press('F5');
  check(action('vertical-cuts').getAttribute('aria-checked') === 'true', 'toggle cut direction');
  input('[data-grid=count]', '12');
  check(all('#collage use').length === 12 && find('#sliceCount').textContent === '12', 'slice count');
  click('vertical-cuts');
  check(action('vertical-cuts').getAttribute('aria-checked') === 'false', 'cut control reflects shortcut');
  press('F4');
  check(action('layout:grid'), 'return to collage');

  assign('pin', 'workspace-save workspace-list workspace-restore arrow pen highlight mosaic clear-annotations live-text translate-selection clear-selection in-place');
  open('pin/image');
  press('F3');
  check(doc.activeElement.id === 'workspaceName', 'restore without a name prompts');
  press('Escape');
  press('F1');
  input('#workspaceName', '评审');
  press('F4');
  press('F1', { isComposing: true });
  check(find('.dialog') && !find('.pin-annotation'), 'workspace owns input');
  press('Enter');
  check(notice().includes('保存工作区'), 'save with entered name');
  press('F2');
  click('workspacePick:1');
  press('F3');
  check(notice().includes('恢复工作区') && !find('.dialog'), 'restore selected workspace');
  press('F1');
  check(!find('.dialog') && notice().includes('保存工作区'), 'reuse name');
  ['arrow','pen','mark','mosaic'].forEach((name, i) => {
    press('F' + (i + 4));
    check(action('pinTool:' + name).getAttribute('aria-pressed') === 'true', 'pin tool ' + name);
    drag('.pin-canvas', '.pin-canvas');
  });
  check(all('.pin-canvas .ink g:first-child > *').length >= 4, 'draw annotations on the pin');
  press('F8');
  check(action('clear-annotations').disabled, 'clear quick annotations');
  press('z', { metaKey: true });
  check(!action('clear-annotations').disabled, 'clear is reversible');
  press('Escape');
  check(!find('.pin-annotation') && stage() === 'pin', 'leave annotation mode');
  click('editPin');
  check(stage() === 'cap', 'full editor');
  press('Escape');
  check(stage() === 'pin', 'back to pin');
  click('popup:pinText');
  check(all('.pin-region').length === 2, 'recognize pin text');
  press('F9');
  check(!find('.pin-region'), 'disable text selection');
  press('F9');
  drag('[data-act="pinSelect:0"]', '[data-act="pinSelect:1"]');
  check(all('.pin-region[aria-pressed=true]').length === 2, 'drag over OCR regions');
  press('F10');
  check(pinned() === 'in-place' && all('.pin-translation').length === 2, 'translate selection');
  press('F11');
  check(!find('.pin-selection'), 'clear text selection');
  click('popup:pin');
  click('pinPreview:compare');
  check(all('.pin-canvas').length === 2, 'side-by-side comparison');
  press('F12');
  check(pinned() === 'in-place' && all('.pin-canvas').length === 1, 'show translation');
  open('pin/file');
  press('F1');
  press('F4');
  check(!find('.dialog,.pin-annotation'), 'file pin has no workspace or image tools');

  checkSnap();
  for (const width of [320, 390, 621, 760, 920]) {
    frame.width = width;
    frame.getBoundingClientRect();
    check(w.innerWidth === width, 'iframe viewport width');
    const tabs = find('#viewer .tabs').getBoundingClientRect();
    const platforms = find('#viewer .platforms').getBoundingClientRect();
    check(tabs.bottom <= platforms.top || tabs.right <= platforms.left, 'review controls overlap');
    for (const platform of ['macos', 'windows', 'linux']) {
      click('platform:' + platform);
      open('prefs/capture');
      inside('[data-act^="snapMode:"]');
      open('history/ocr');
      check(!find('.history .foot,.split-tools .segment,.clip-top .notice'), 'history chrome');
      inside('.split-tools button,.ocr button,.inspect-actions button');
      click('drawer:tag');
      inside('.name-actions button');
      open('pin/annotate');
      inside('.pin-tools button,.pin-annotation button');
      open('pin/workspace');
      inside('.dialog button');
      press('Escape');
      // Use the visible tab for a plain page change. Only review states
      // need a hash navigation inside this repeated viewport sweep.
      click('page:grid');
      inside('.grid-side .item button');
      open('grid/split');
      inside('.grid-side .toggle,.grid-side input');
      for (const audio of [false, true]) {
        open(platform === 'linux' ? 'record/ffmpeg' : 'record/mp4');
        choose('recordFormat', 'H.264 MP4');
        if (audio) click('recordAudio');
        inside('.launch button,.launch select');
        choose('delay', '0s');
        click('startRec');
        click('stopRec');
        inside('.playback button,.workspace .top .ico,.workspace .cap-status');
        if (width >= 760) checkCaptions(platform);
        if (platform === 'linux' && width >= 760) {
          find('.window-controls .close-recording').click();
          check(find('.dialog'), 'caption close bypassed recording discard confirmation');
        } else {
          click('discard');
        }
        click('discardNow');
      }
    }
  }
  check(!errors.length, 'uncaught page errors');
}

test('Crisp design interactions, shortcut scopes and narrow layouts', () => {
  const executable = browser();
  assert.ok(executable, 'Set CRISP_DESIGN_BROWSER to a Chrome, Chromium or Edge executable');
  const root = mkdtempSync(join(tmpdir(), 'crisp-design-'));
  try {
    const source = readFileSync(join(__dirname, '../../docs/design/crisp.html'), 'utf8');
    const page = join(root, 'test.html');
    writeFileSync(page, source.replace('</body>', () => `<script>
      try {
        document.currentScript.remove();
        (${exercise})('<!doctype html>' + document.documentElement.outerHTML);
        document.body.textContent = 'design-ok';
      } catch (e) { document.body.textContent = e.stack || String(e); }
    </script></body>`));
    const output = execFileSync(executable, [
      '--headless', '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
      '--disable-extensions', '--disable-sync', '--disable-component-update', '--disable-gpu',
      '--user-data-dir=' + join(root, 'profile'), '--dump-dom', pathToFileURL(page).href + '?platform=linux#record/mp4',
    ], { timeout: 60000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
    assert.equal(output.match(/<body>([\s\S]*?)<\/body>/)?.[1].trim().slice(0, 1500), 'design-ok');
  } finally {
    rmSync(root, { recursive: true, force: true, maxRetries: 3 });
  }
});
