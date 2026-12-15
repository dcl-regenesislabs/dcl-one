import React from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';

import { Alert } from './index';

describe('Alert', () => {
  afterEach(cleanup);

  it.each([
    ['error', 'alert'],
    ['warning', 'alert'],
    ['info', 'status'],
    ['success', 'status'],
  ] as const)('a message of severity %s has the role %s', (severity, role) => {
    render(<Alert severity={severity}>The file was removed</Alert>);

    expect(screen.getByRole(role).textContent).toBe('The file was removed');
  });

  it('shows the title above the message, and the caller can replace the role', () => {
    render(
      <Alert
        severity="warning"
        role="note"
        title="Back up first"
      >
        Unused files are deleted.
      </Alert>,
    );

    const note = screen.getByRole('note');
    expect(note.textContent).toBe('Back up firstUnused files are deleted.');
    expect(screen.queryByRole('alert')).toBeNull();
  });
});
