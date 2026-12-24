/**
 * Opening a portfolio member that is not a PDF with the system's default app.
 *
 * A file inside a PDF can come from anyone, and handing it to the system runs
 * whatever program the system picks for its type. So the reader is asked
 * first, by name, before anything is written to disk; and the host refuses a
 * type it will not hand over at all (a program or script, for instance), in
 * which case the reader is offered the folder instead.
 */
import { visiblePath } from './link-follow';

/** The exact error the host returns when it refuses to open a member because
 * of its file type. Matched whole, so no other failure is mistaken for it. */
export const UNSAFE_MEMBER_TYPE = 'UNSAFE_MEMBER_TYPE';

export function isUnsafeMemberType(e: unknown): boolean {
  return (e instanceof Error ? e.message : String(e)) === UNSAFE_MEMBER_TYPE;
}

/** The member's name as the confirmation shows it. The name comes from the
 * document, and a direction override or line break in it could make the
 * dialog show a different name, or a different extension, from the file that
 * would open. */
export function shownMemberName(name: string): string {
  return visiblePath(name);
}

export interface ExternalOpenSteps {
  /** Ask whether to open the member; `shownName` is safe to display. */
  confirm: (shownName: string) => Promise<boolean>;
  /** Extract the member and return the path it was written to. */
  extract: () => Promise<string>;
  /** Hand the extracted file to the system's default app. */
  open: (path: string) => Promise<void>;
  /** Tell the reader the type was refused; true when they ask to see the
   * file in its folder. */
  offerReveal: () => Promise<boolean>;
  /** Show the extracted file, selected, in the file manager. */
  reveal: (path: string) => Promise<void>;
}

export type ExternalOpenOutcome = 'opened' | 'declined' | 'refused' | 'revealed';

/** Run the open: confirm, extract, open, and on a type refusal offer the
 * folder. Any other failure is thrown for the caller to report. */
export async function openMemberExternally(
  name: string,
  steps: ExternalOpenSteps,
): Promise<ExternalOpenOutcome> {
  if (!(await steps.confirm(shownMemberName(name)))) return 'declined';
  const path = await steps.extract();
  try {
    await steps.open(path);
    return 'opened';
  } catch (e: unknown) {
    if (!isUnsafeMemberType(e)) throw e;
  }
  if (!(await steps.offerReveal())) return 'refused';
  await steps.reveal(path);
  return 'revealed';
}
