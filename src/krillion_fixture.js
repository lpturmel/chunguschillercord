'use strict';
const capability = location.hash.slice(1);
history.replaceState(null, '', location.pathname);
const status = document.querySelector('#status');
const form = document.querySelector('#round');
const input = document.querySelector('#answer');
const label = document.querySelector('#question');
const answers = [];
async function request(path, body) {
  const response = await fetch(path, {method: body ? 'POST' : 'GET', headers: {Authorization: `Bearer ${capability}`, ...(body ? {'Content-Type': 'application/json'} : {})}, ...(body ? {body: JSON.stringify(body)} : {})});
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}
function question() { label.textContent = `Round ${answers.length + 1} of 7: what is ${answers.length + 1} + 1?`; input.value = ''; input.focus(); }
request('/krillion/session').then(session => {
  if (session.score != null) { status.textContent = `Already finished: ${session.score} points. Your result is saved.`; return; }
  status.textContent = `Fixture puzzle ${session.puzzle}. Keep this tab open; resume with the printed preview URL if needed.`;
  form.hidden = false; question();
}).catch(error => { status.textContent = error.message; });
form.addEventListener('submit', async event => {
  event.preventDefault();
  if (answers.length < 7) answers.push(input.value);
  if (answers.length < 7) { question(); return; }
  form.hidden = true;
  try { const result = await request('/krillion/complete', {answers}); status.textContent = `Finished: ${result.score} points. Saved to the ${result.delivery}.`; }
  catch(error) { status.textContent = `${error.message}. Reload to check whether the result was saved.`; }
});
