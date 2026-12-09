/**
 * Before a broker login (Profile, Devices, API Key) the menu does not ask for
 * broker capabilities: there are none, and each refused request used to land
 * on the sign-in view and count against the sign-in limit.
 */
import { renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { useAuthStore } from '@/stores/authStore'
import { useBrokerStore } from '@/stores/brokerStore'

import { useProfileMenuItems } from './useProfileMenuItems'

const { fetchCapabilities: realFetch } = useBrokerStore.getState()

afterEach(() => {
  vi.restoreAllMocks()
  useBrokerStore.setState({ fetchCapabilities: realFetch })
  useAuthStore.setState({ user: null, isAuthenticated: false })
  useBrokerStore.getState().clearCapabilities()
})

function signIn(broker: string | null) {
  useAuthStore.setState({
    user: { username: 'trader', broker, isLoggedIn: true, loginTime: new Date().toISOString() },
    isAuthenticated: true,
  })
}

describe('useProfileMenuItems', () => {
  it('does not ask for capabilities while no broker is logged in', () => {
    const fetchCapabilities = vi.fn().mockResolvedValue(undefined)
    useBrokerStore.setState({ fetchCapabilities })
    signIn(null)

    renderHook(() => useProfileMenuItems())

    expect(fetchCapabilities).not.toHaveBeenCalled()
  })

  it('asks once a broker is logged in', () => {
    const fetchCapabilities = vi.fn().mockResolvedValue(undefined)
    useBrokerStore.setState({ fetchCapabilities })
    signIn('zerodha')

    renderHook(() => useProfileMenuItems())

    expect(fetchCapabilities).toHaveBeenCalledTimes(1)
  })
})
