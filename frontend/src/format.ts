export function displayPath(path: string): string {
  // These are intentionally escaped: Git filenames can contain terminal controls.
  // eslint-disable-next-line no-control-regex
  return path.replace(/[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g,
    char => char === '\n' ? '\\n' : char === '\t' ? '\\t' : `\\u{${char.codePointAt(0)!.toString(16)}}`)
}
export function shortRef(ref: string): string { return ref.replace(/^refs\/(heads|tags|remotes)\//, '') }
export function relativeDate(seconds: number): string {
  const days = Math.floor((Date.now() / 1000 - seconds) / 86400)
  if (days < 1) return new Date(seconds * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  if (days === 1) return 'Yesterday'
  if (days < 7) return `${days} days ago`
  return new Date(seconds * 1000).toLocaleDateString([], { month: 'short', day: 'numeric' })
}
export function clock(ms: number, seconds = false): string {
  const time = new Date(ms)
  const text = time.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit', ...(seconds && { second: '2-digit' }) })
  return time.toDateString() === new Date().toDateString() ? text : `${time.toLocaleDateString([], { month: 'short', day: 'numeric' })}, ${text}`
}
export function ago(ms: number): string {
  const minutes = Math.floor((Date.now() - ms) / 60_000)
  if (minutes < 1) return 'just now'
  if (minutes < 60) return `${minutes} ${minutes === 1 ? 'minute' : 'minutes'} ago`
  const hours = Math.floor(minutes / 60)
  if (hours < 24) return `${hours} ${hours === 1 ? 'hour' : 'hours'} ago`
  const days = Math.floor(hours / 24)
  return `${days} ${days === 1 ? 'day' : 'days'} ago`
}

// A browser gives typed text back with plain line ends, whatever the file had.
export function sameLineEnds(text: string, original: string) {
  const windows = original.split('\r\n').length - 1
  const all = original.split('\n').length - 1
  return windows * 2 > all ? text.replace(/\r?\n/g, '\r\n') : text
}
