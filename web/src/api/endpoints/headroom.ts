import type { HeadroomStatusResponse } from '../types'
import { request } from '../runtime'

const headroomEndpoints = {
  // Headroom: status only. Process management
  // (start/stop/restart/extras) is a named 501 on the
  // server and has no UI surface.
  getHeadroomStatus: () => request<HeadroomStatusResponse>('/api/headroom/status'),
}

export default headroomEndpoints
