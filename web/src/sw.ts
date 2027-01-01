/// <reference lib="webworker" />
// 9router-rs Service Worker (built to /sw.js, root scope).
export const SW_CACHE_NAME = '9router-rs-static-v1'
export const SW_BYPASS_PREFIXES = [
  '/api',
  '/v1',
  '/usage',
  '/translator',
  '/login',
  '/dashboard',
  '/debug',
] as const

export function isBypassPath(pathname: string): boolean {
  return SW_BYPASS_PREFIXES.some((prefix) => pathname.startsWith(prefix))
}

interface PushPayload {
  title: string
  body?: string
  icon?: string
}

const sw = self as unknown as ServiceWorkerGlobalScope

sw.addEventListener('install', () => {
  void sw.skipWaiting()
})

sw.addEventListener('activate', (event) => {
  event.waitUntil(
    sw.clients.claim().then(async () => {
      const keys = await sw.caches.keys()
      await Promise.all(
        keys.filter((key) => key !== SW_CACHE_NAME).map((key) => sw.caches.delete(key)),
      )
    }),
  )
})

sw.addEventListener('fetch', (event) => {
  const url = new URL(event.request.url)
  if (event.request.method !== 'GET' || isBypassPath(url.pathname)) return
  event.respondWith(
    fetch(event.request).catch(async () => {
      const cached = await sw.caches.match(event.request)
      if (cached) return cached
      if (event.request.mode === 'navigate') {
        const indexCached = await sw.caches.match('/')
        if (indexCached) return indexCached
      }
      return new Response('Network error or server daemon offline', {
        status: 503,
        statusText: 'Service Unavailable',
        headers: { 'Content-Type': 'text/plain; charset=utf-8' },
      })
    }),
  )
})

sw.addEventListener('push', (event) => {
  if (!event.data) return
  try {
    const data = event.data.json() as PushPayload
    const options: NotificationOptions = {
      body: data.body,
      icon: data.icon || '/favicon.svg',
      badge: '/favicon.svg',
      vibrate: [100, 50, 100],
      data: { dateOfArrival: Date.now(), primaryKey: '2' },
    }
    event.waitUntil(sw.registration.showNotification(data.title, options))
  } catch (e) {
    console.error('Error showing notification in sw.js:', e)
  }
})

sw.addEventListener('notificationclick', (event) => {
  event.notification.close()
  event.waitUntil(sw.clients.openWindow('/'))
})
