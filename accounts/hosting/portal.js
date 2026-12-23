const field = id => document.getElementById(id)
const login = field('login')
const message = field('message')
let path
let verified = false

function restart() {
  verified = false
  login.hidden = false
  login.elements.email.disabled = false
  login.elements.code.value = ''
  login.elements.code.required = false
  field('verify').hidden = true
  field('restart').hidden = true
  field('home').hidden = true
  field('pair').hidden = true
  field('link').value = ''
  login.querySelector('button').textContent = 'Send code'
  message.textContent = ''
  login.elements.email.focus()
}
field('restart').onclick = restart

async function call(url, body, method = 'POST') {
  const response = await fetch(url, {
    method,
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify(body),
    redirect: 'error'
  })
  if (response.status === 401 && verified) restart()
  if (!response.ok) throw new Error(response.status === 401
    ? 'Sign in again with a fresh code.'
    : 'Could not complete this request. Check your connection and try again.')
  if (response.status !== 204) return response.json()
}

async function work(button, task) {
  button.disabled = true
  message.textContent = 'Working…'
  try {
    message.textContent = await task()
  } catch (error) {
    message.textContent = error.message
  } finally {
    button.disabled = false
    if (verified && !login.hidden) button.focus()
  }
}

login.onsubmit = event => {
  event.preventDefault()
  const button = login.querySelector('button')
  field('restart').disabled = true
  work(button, async () => {
    const email = login.elements.email.value
    const code = login.elements.code
    if (!verified && field('verify').hidden) {
      await call('/signup', {email})
      field('verify').hidden = false
      field('restart').hidden = false
      login.elements.email.disabled = true
      code.required = true
      code.focus()
      button.textContent = 'Sign in'
      return 'Check your email for a code.'
    }
    if (!verified) {
      await call('/verify', {email, code: code.value})
      verified = true
      code.value = ''
      code.required = false
      field('verify').hidden = true
      button.textContent = 'Open my home'
    }
    const account = await call('/homes')
    path = '/homes/' + account.home
    field('mcp').value = account.mcp
    field('export').href = path + '/export'
    login.reset()
    login.hidden = true
    field('home').hidden = false
    return 'Your home is ready.'
  }).finally(() => { field('restart').disabled = false })
}
for (const device of ['mac', 'phone']) {
  field(device).onclick = () => work(field(device), async () => {
    const {link} = await call(path + '/pair/' + device)
    field('pair').hidden = false
    field('link').value = link
    field('link').select()
    return device === 'mac' ? 'Use this link with hx-agent pair on your Mac.'
      : 'Paste this link in Settings on your iPhone.'
  })
}
field('leave').onclick = () => work(field('leave'), async () => {
  await call(path, undefined, 'DELETE')
  field('home').remove()
  return 'Your home has been deleted.'
})
