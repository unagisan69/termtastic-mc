'use strict';
let settingsSignature = '', settingsBusy = false;

function settingsField(form, label, value, options = {}) {
  const group = element('div', 'setting-control'), caption = element('label', '', label);
  const input = element('input');
  Object.assign(input, options);
  input.value = value;
  caption.append(input);
  group.append(caption); form.append(group);
  return input;
}

function settingsForm(title, label, submit) {
  const form = element('form', 'settings-form'), status = element('p');
  const actions = element('div', 'bar'), save = element('button', '', label);
  save.type = 'submit'; status.setAttribute('role', 'status'); actions.append(save);
  form.append(element('h3', '', title));
  form.onsubmit = async event => {
    event.preventDefault();
    if (settingsBusy) return;
    settingsBusy = true; save.disabled = true; status.textContent = '';
    try { await submit(); status.textContent = 'Saved'; }
    catch (error) { status.textContent = error.message; }
    finally { settingsBusy = false; save.disabled = false; }
  };
  return {form, actions, status};
}

async function loadSettings() {
  const data = await api('/api/settings');
  if (view !== 'settings' || settingsBusy) return;
  const signature = JSON.stringify(data);
  if ($('web-settings') && (signature === settingsSignature || $('web-settings').contains(document.activeElement))) return;
  settingsSignature = signature;
  const box = element('div'); box.id = 'web-settings';
  const adverts = settingsForm('Automatic adverts', 'Save advert preferences', () =>
    api('/api/settings/adverts', {connect: connect.checked, hourly: hourly.checked}));
  const connect = settingsField(adverts.form, 'Zero-hop advert on radio connect', '', {type: 'checkbox', checked: data.advert_connect});
  const hourly = settingsField(adverts.form, 'Hourly zero-hop advert', '', {type: 'checkbox', checked: data.advert_hourly});
  adverts.form.append(adverts.actions, adverts.status);
  box.append(adverts.form);

  if (!data.online) {
    box.append(element('p', 'empty', 'Connect to the companion to change settings.'));
    $('content').replaceChildren(box); return;
  }

  const identity = settingsForm('Identity', 'Save name', () => api('/api/settings/name', {name: name.value}));
  const name = settingsField(identity.form, 'Node name', data.name || '', {maxLength: 31, required: true});
  for (const [label, flood] of [['Send zero-hop advert', false], ['Send flood advert', true]]) {
    const announce = element('button', 'plain', label); announce.type = 'button';
    announce.onclick = async () => {
      if (flood && !confirm('Send an advert through mesh repeaters?')) return;
      announce.disabled = true;
      try { await api('/api/settings/announce', {flood}); identity.status.textContent = 'Advert accepted by radio'; }
      catch (error) { identity.status.textContent = error.message; }
      finally { announce.disabled = false; }
    };
    identity.actions.append(announce);
  }
  identity.form.append(identity.actions, identity.status);
  box.append(identity.form);
  if (data.radio) {
    const fields = {};
    const radio = settingsForm('Radio', 'Apply radio settings', () => api('/api/settings/radio',
      Object.fromEntries(Object.entries(fields).map(([key, input]) => [key, input.valueAsNumber]))));
    for (const [key, label, step, min, max] of [
      ['frequency_mhz', 'Frequency (MHz)', '0.001', 100, 1000],
      ['bandwidth_khz', 'Bandwidth (kHz)', '0.001', 15.625, 500],
      ['spreading_factor', 'Spreading factor', '1', 5, 12],
      ['coding_rate', 'Coding rate', '1', 5, 8],
    ]) {
      fields[key] = settingsField(radio.form, label, data.radio[key], {type: 'number', step, min, max, required: true});
    }
    radio.form.append(radio.actions, radio.status);
    box.append(radio.form);
  }
  $('content').replaceChildren(box);
}
