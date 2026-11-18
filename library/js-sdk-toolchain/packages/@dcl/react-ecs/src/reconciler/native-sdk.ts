import React from 'react'
import { Button, Dropdown, Input, InteractableArea, Label, ScreenInsetArea, UiEntity } from '../components'
import { getInteractableArea, getScaleCtx, getScreenInsetArea, getUiScaleFactor } from '../components/utils'
import type { NativeRendererOf } from './native'

/**
 * What the native renderer is given for a scene built with this SDK: the React this package
 * depends on, and this package's own components and what they read of the screen.
 * @internal
 */
export function thisSdk(): NativeRendererOf {
  return {
    dispatchers: (React as any).__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED.ReactCurrentDispatcher,
    components: [UiEntity, Label, Button, Input, Dropdown, ScreenInsetArea, InteractableArea],
    screen(into) {
      const canvas = getScaleCtx()
      const inset = getScreenInsetArea()
      const interactable = getInteractableArea()
      into[0] = getUiScaleFactor()
      into[1] = canvas ? canvas.width : NaN
      into[2] = canvas ? canvas.height : NaN
      into[3] = inset.top
      into[4] = inset.left
      into[5] = inset.right
      into[6] = inset.bottom
      into[7] = interactable.top
      into[8] = interactable.left
      into[9] = interactable.right
      into[10] = interactable.bottom
    }
  }
}
