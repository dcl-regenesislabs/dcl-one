import type {
  ComponentDefinition,
  CompositeDefinition,
  Entity,
  IEngine,
  OnChangeFunction,
} from '@dcl/ecs';
import { CrdtMessageType } from '@dcl/ecs';
import type { FileSystemInterface } from '../types';
import type { InspectorPreferences } from '../../logic/preferences/types';
import { EditorComponentNames } from '../../sdk/components';
import { ErrorHandler } from './error-handler';

export enum OperationType {
  SCENE_UPDATE = 'scene_update',
  COMPOSITE_UPDATE = 'composite_update',
  UNDO_CAPTURE = 'undo_capture',
  FILE_OPERATION = 'file_operation',
}

export interface BaseOperation {
  type: OperationType;
  entity: Entity;
  componentName: string;
  operation: CrdtMessageType;
  timestamp: number;
}

export interface SceneOperation extends BaseOperation {
  type: OperationType.SCENE_UPDATE;
  componentValue: unknown;
}

export interface CompositeOperation extends BaseOperation {
  type: OperationType.COMPOSITE_UPDATE;
  componentValue: unknown;
}

export interface UndoCaptureOperation extends BaseOperation {
  type: OperationType.UNDO_CAPTURE;
  componentValue: unknown;
}

export type Operation = SceneOperation | CompositeOperation | UndoCaptureOperation;

export interface Transaction {
  id: string;
  operations: Operation[];
  source: 'engine' | 'undo' | 'redo' | 'external';
  completed: boolean;
  /** Holds changes the sender took back before sending them (a failed `create_entities`). */
  rollback?: boolean;
}

export interface StateProvider {
  readonly name: string;
  canHandle(operation: Operation): boolean;
  processOperation(operation: Operation, transaction: Transaction): Promise<void>;
  onTransactionComplete(transaction: Transaction): Promise<void>;
}

export interface StateManagerOptions {
  fs: FileSystemInterface;
  engine: IEngine;
  getInspectorPreferences: () => InspectorPreferences;
  compositePath: string;
}

// How long an undo, redo or import waits for the scene's previous write before giving up.
export const IDLE_WAIT_TIMEOUT_MS = 30_000;
export const IDLE_WAIT_TIMEOUT_ERROR = 'Timed out waiting for the scene to finish saving';

export class StateManager {
  private providers = new Map<string, StateProvider>();
  private pendingTransaction: Transaction | null = null;
  private transactionQueue: Transaction[] = [];
  private processing = false;
  // Resolved when `processing` goes back to false, so an explicit transaction can wait its turn.
  private idleWaiters: Array<() => void> = [];
  // Tail of the explicit-transaction chain: each executeTransaction runs after the previous one.
  private explicitTail: Promise<unknown> = Promise.resolve();
  // Engine changes are ignored only while an explicit transaction (undo/redo/import) mutates
  // the engine itself: those are persisted by their caller and must not be re-captured. They
  // are NOT ignored while the queue is being persisted — persisting awaits disk writes, and
  // any edit that lands meanwhile (the next keystroke of a rename) has to be queued, or it is
  // silently lost even though the engine already holds it.
  private captureSuspended = false;
  private capturingRollback = false;
  private readonly fs: FileSystemInterface;
  private readonly engine: IEngine;
  private readonly getInspectorPreferences: () => InspectorPreferences;
  private readonly compositePath: string;
  private pendingTimeouts = new Set<NodeJS.Timeout>();

  constructor(options: StateManagerOptions) {
    this.fs = options.fs;
    this.engine = options.engine;
    this.getInspectorPreferences = options.getInspectorPreferences;
    this.compositePath = options.compositePath;
  }

  registerProvider(provider: StateProvider): void {
    this.providers.set(provider.name, provider);
  }

  unregisterProvider(name: string): void {
    this.providers.delete(name);
  }

  getProvider<T extends StateProvider>(name: string): T | undefined {
    return this.providers.get(name) as T;
  }

  createOnChangeHandler(): OnChangeFunction {
    return (entity, operation, component, componentValue) => {
      if (this.captureSuspended) return;

      const opType = this.determineOperationType(operation, component);
      const baseOp = {
        entity,
        componentName: component?.componentName || 'unknown',
        operation,
        timestamp: Date.now(),
      };

      let op: Operation;
      switch (opType) {
        case OperationType.SCENE_UPDATE:
          op = { ...baseOp, type: OperationType.SCENE_UPDATE, componentValue };
          break;
        case OperationType.COMPOSITE_UPDATE:
          op = { ...baseOp, type: OperationType.COMPOSITE_UPDATE, componentValue };
          break;
        case OperationType.UNDO_CAPTURE:
          op = { ...baseOp, type: OperationType.UNDO_CAPTURE, componentValue };
          break;
        default:
          op = { ...baseOp, type: OperationType.UNDO_CAPTURE, componentValue };
      }

      this.addToCurrentTransaction(op);
    };
  }

  private determineOperationType(
    operation: CrdtMessageType,
    component: ComponentDefinition<unknown> | undefined,
  ): OperationType {
    if (!component) return OperationType.COMPOSITE_UPDATE;

    switch (component.componentName) {
      case EditorComponentNames.Scene:
        return OperationType.SCENE_UPDATE;
      case EditorComponentNames.Selection:
        return OperationType.UNDO_CAPTURE;
      default:
        if (
          operation === CrdtMessageType.PUT_COMPONENT ||
          operation === CrdtMessageType.DELETE_COMPONENT
        ) {
          return OperationType.COMPOSITE_UPDATE;
        }
        return OperationType.UNDO_CAPTURE;
    }
  }

  /** Runs `update` synchronously, marking the transaction its engine changes join as a rollback. */
  captureRollback(update: () => void): void {
    this.capturingRollback = true;
    try {
      update();
    } finally {
      this.capturingRollback = false;
    }
  }

  private addToCurrentTransaction(operation: Operation): void {
    if (!this.pendingTransaction) {
      this.pendingTransaction = {
        id: crypto.randomUUID(),
        operations: [],
        source: 'engine',
        completed: false,
      };

      /**
       * Use setTimeout(0) to batch operations into a single transaction.
       *
       * This delays the transaction commit until the next tick of the event loop,
       * allowing multiple synchronous operations to be grouped together.
       *
       * Example without batching:
       *   component1.update() → Transaction 1 → Process → Complete
       *   component2.update() → Transaction 2 → Process → Complete
       *   component3.update() → Transaction 3 → Process → Complete
       *
       * Example with batching (more efficient? probably):
       *   component1.update() → \
       *   component2.update() → → Single Transaction → Process → Complete
       *   component3.update() → /
       */
      const timeoutId = setTimeout(() => {
        this.pendingTimeouts.delete(timeoutId);
        this.commitPendingTransaction();
      }, 0);
      this.pendingTimeouts.add(timeoutId);
    }

    if (this.capturingRollback) this.pendingTransaction.rollback = true;
    this.pendingTransaction.operations.push(operation);

    // NOTE: we deliberately do NOT force-commit mid-burst on a size cap. Committing splits a
    // single synchronous change burst across more than one transaction, i.e. more than one undo
    // entry — so a large operation (e.g. adding a multi-entity composite) is only partially
    // undone by a single Ctrl+Z, leaving orphaned entities in the scene files/preview (#1460).
    // The whole burst now lands in ONE transaction, committed together on the setTimeout(0)
    // above, so the operation stays atomic. A burst is bounded by the size of one user
    // operation; the initial scene-load burst is the only large one and it commits once too.
  }

  private async commitPendingTransaction(): Promise<void> {
    if (!this.pendingTransaction || this.pendingTransaction.operations.length === 0) {
      this.pendingTransaction = null;
      return;
    }

    const transaction = this.pendingTransaction;
    this.pendingTransaction = null;
    transaction.completed = true;

    this.transactionQueue.push(transaction);
    await this.processTransactionQueue();
  }

  private async processTransactionQueue(): Promise<void> {
    if (this.processing || this.transactionQueue.length === 0) {
      return;
    }

    this.processing = true;

    try {
      while (this.transactionQueue.length > 0) {
        const transaction = this.transactionQueue.shift()!;
        await this.processTransaction(transaction);
      }
    } catch (error) {
      console.error('Error processing transaction queue:', error);
    } finally {
      this.setIdle();
    }
  }

  private setIdle(): void {
    this.processing = false;
    const waiters = this.idleWaiters;
    this.idleWaiters = [];
    for (const resolve of waiters) resolve();
  }

  /**
   * Resolves once nothing is being written. Rejects after `IDLE_WAIT_TIMEOUT_MS` so an undo or
   * import queued behind a write that never settles fails with an error instead of hanging, and
   * the explicit transactions after it still get their turn.
   */
  private async waitUntilIdle(): Promise<void> {
    const deadline = Date.now() + IDLE_WAIT_TIMEOUT_MS;
    while (this.processing) {
      const remaining = deadline - Date.now();
      if (remaining <= 0) throw new Error(IDLE_WAIT_TIMEOUT_ERROR);
      let waiter: (() => void) | undefined;
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        await new Promise<void>((resolve, reject) => {
          waiter = resolve;
          this.idleWaiters.push(resolve);
          timer = setTimeout(() => reject(new Error(IDLE_WAIT_TIMEOUT_ERROR)), remaining);
        });
      } finally {
        clearTimeout(timer);
        this.idleWaiters = this.idleWaiters.filter(w => w !== waiter);
      }
    }
  }

  private async processTransaction(transaction: Transaction): Promise<void> {
    const providers = Array.from(this.providers.values());

    for (const provider of providers) {
      const handledOperations = transaction.operations.filter(op => provider.canHandle(op));

      if (handledOperations.length > 0) {
        try {
          await Promise.allSettled(
            handledOperations.map(op => provider.processOperation(op, transaction)),
          );
        } catch (error) {
          ErrorHandler.handleError(
            'Provider failed to process operations',
            { provider: provider.name, transaction: transaction.id },
            error as Error,
          );
        }
      }
    }

    // complete transactions sequentially to maintain consistency
    for (const provider of providers) {
      try {
        await provider.onTransactionComplete(transaction);
      } catch (error) {
        ErrorHandler.handleError(
          'Provider failed to complete transaction',
          { provider: provider.name, transaction: transaction.id },
          error as Error,
        );
      }
    }
  }

  /**
   * Runs `operations` (an undo/redo or a file import/removal) with engine capture suspended.
   *
   * Explicit transactions run one at a time and wait for the queue to finish persisting: two
   * catalog drops in quick succession each import their files here, and the second must wait
   * for the first (and for the scene write the first drop started) instead of failing.
   */
  executeTransaction<T>(source: Transaction['source'], operations: () => Promise<T>): Promise<T> {
    const run = async (): Promise<T> => {
      // An edit made in the same tick (still waiting for its setTimeout(0) commit) goes first, so
      // an edit followed at once by Ctrl+Z undoes that edit.
      if (this.pendingTransaction) await this.commitPendingTransaction();
      await this.waitUntilIdle();
      this.processing = true;
      this.captureSuspended = true;

      try {
        return await operations();
      } finally {
        this.captureSuspended = false;
        this.setIdle();
        await this.processTransactionQueue();
      }
    };

    const result = this.explicitTail.then(run, run);
    this.explicitTail = result.catch(() => undefined);
    return result;
  }

  getComposite(): CompositeDefinition | null {
    const compositeProvider = this.getProvider('composite');
    return (compositeProvider as any)?.getComposite?.() || null;
  }

  async dispose(): Promise<void> {
    for (const timeout of Array.from(this.pendingTimeouts)) {
      clearTimeout(timeout);
    }
    this.pendingTimeouts.clear();

    if (this.pendingTransaction) {
      await this.commitPendingTransaction();
    }

    while (this.transactionQueue.length > 0) {
      await this.processTransactionQueue();
    }

    this.providers.clear();
  }
}
