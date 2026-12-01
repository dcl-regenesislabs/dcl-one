import { bestEffortCommerceAnalytics, type ShellCommerceAnalytics } from '@explorer-core/features/shop/commerceAnalytics'
import { unitsOf, type ShopBuyRequest } from '@dcl/one-ui/apps/shop/shopProtocol'
import type { ShopPaymentMethod } from '@dcl/one-ui/apps/shop/ui'
import type { Operation, Quote } from './purchase'

interface Attempt {
  request: ShopBuyRequest
  operations: Operation[]
  cartSize: number
  reviewed: boolean
  prompted: boolean
  running: boolean
  end?: 'reported' | 'requote'
  startedAt?: number
  method?: ShopPaymentMethod
}

const isInProgress = (part: Operation): boolean => part.state === 'processing' || part.state === 'pending' || part.state === 'reviewing'
const paymentType = (method: ShopPaymentMethod | undefined): string | null => method === 'split' ? 'credits_and_mana' : (method ?? null)
const stageOf = (attempt: Attempt): 'checkout' | 'purchase' => attempt.method == null ? 'checkout' : 'purchase'

export function createPurchaseAnalytics(send: ShellCommerceAnalytics | undefined, now: () => number) {
  const attempts = new WeakMap<Operation, Attempt>()
  const activeCarts = new WeakMap<ShopBuyRequest, Attempt>()
  const report = send && bestEffortCommerceAnalytics(send)

  const emit = (op: Operation, event: Parameters<ShellCommerceAnalytics>[1], properties: Record<string, unknown>): void => {
    if (op.buyer) report?.(op.buyer, event, properties)
  }
  const failure = (op: Operation, attempt: Attempt): void =>
    emit(op, 'Shop Purchase Failed', { step: stageOf(attempt), payment_type: paymentType(attempt.method), ...(attempt.request.cart ? { cart_size: attempt.cartSize } : {}) })

  function finish(op: Operation): void {
    const attempt = attempts.get(op)
    if (!attempt || attempt.running || attempt.end || attempt.operations.some(isInProgress)) return
    attempt.end = 'reported'
    const bought = attempt.operations.filter((part) => part.state === 'succeeded')
    if (bought.length === 0) {
      if (attempt.operations.some((part) => part.state === 'failed')) failure(op, attempt)
      else if (attempt.operations.some((part) => part.state === 'cancelled')) {
        emit(op, 'Shop Purchase Cancelled', attempt.request.cart ? {
          step: stageOf(attempt), cart_size: attempt.cartSize, payment_type: paymentType(attempt.method)
        } : { stage: stageOf(attempt) })
      }
      return
    }

    const itemsCount = bought.reduce((total, part) => total + unitsOf(part.items), 0)
    emit(op, 'Shop Completed Purchase', {
      items_count: itemsCount,
      payment_type: paymentType(attempt.method),
      ...(attempt.request.cart
        ? { partial: itemsCount < attempt.cartSize, ...(attempt.method === 'credits' ? { no_crypto_step: true } : {}) }
        : { duration_sec: Math.max(0, now() - (attempt.startedAt ?? now())) / 1000 })
    })
  }

  return {
    open(op: Operation, request: ShopBuyRequest, retryOf?: Operation): void {
      if (!report || !op.buyer) return
      const current = retryOf == null ? activeCarts.get(request) : undefined
      if (current) {
        current.operations.push(op)
        attempts.set(op, current)
        return
      }
      const previous = retryOf?.buyer === op.buyer ? attempts.get(retryOf) : undefined
      const continued = previous?.end === 'requote' ? previous : undefined
      attempts.set(op, {
        request,
        operations: [op],
        cartSize: unitsOf(request.items),
        reviewed: previous?.reviewed ?? false,
        prompted: continued?.prompted ?? false,
        running: false,
        startedAt: continued?.startedAt,
        method: continued?.method
      })
      if (!request.cart && !previous) emit(op, 'Shop Started Checkout', { source: 'in_world' })
    },
    reviewed(op: Operation, quote: Quote): void {
      const attempt = attempts.get(op)
      if (!attempt?.request.cart || attempt.reviewed) return
      attempt.reviewed = true
      emit(op, 'Shop Started Checkout', {
        checkout_source: 'cart',
        cart_size: attempt.cartSize,
        ...(quote.creditsUnread || quote.parts.length === 0 ? {} : { has_sufficient_credits: quote.balance >= quote.total })
      })
    },
    prompt(op: Operation): void {
      const attempt = attempts.get(op)
      if (!attempt || attempt.prompted) return
      attempt.prompted = true
      emit(op, 'Shop Buy Credits Prompted', { from: attempt.request.cart ? 'cart_checkout' : 'checkout' })
    },
    start(op: Operation, method: ShopPaymentMethod): void {
      const attempt = attempts.get(op)
      if (!attempt) return
      attempt.running = true
      attempt.method = method
      if (attempt.request.cart) activeCarts.set(attempt.request, attempt)
      if (attempt.startedAt != null) return
      attempt.startedAt = now()
      if (!attempt.request.cart) emit(op, 'Shop Started Purchase', { payment_type: paymentType(method) })
    },
    done(op: Operation): void {
      const attempt = attempts.get(op)
      if (!attempt) return
      attempt.running = false
      activeCarts.delete(attempt.request)
      finish(op)
    },
    fail(op: Operation): void {
      const attempt = attempts.get(op)
      if (!attempt || attempt.end || attempt.operations.length > 1) return
      attempt.end = 'reported'
      failure(op, attempt)
    },
    requote(op: Operation): void {
      const attempt = attempts.get(op)
      if (attempt && !attempt.end) attempt.end = 'requote'
    },
    finish,
    navigate(op: Operation, destination: 'get_credits' | 'backpack', stage: 'insufficient_funds' | 'success'): void {
      const attempt = attempts.get(op)
      if (attempt && !attempt.request.cart) emit(op, 'credits_purchase_nav_clicked', { destination, stage })
    },
    retry(op: Operation): void {
      const attempt = attempts.get(op)
      if (attempt) emit(op, 'credits_purchase_retry_clicked', attempt.request.cart ? { checkout_source: 'cart' } : {})
    }
  }
}
