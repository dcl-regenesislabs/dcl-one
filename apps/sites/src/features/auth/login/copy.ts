// from: auth@e081cc6:src/modules/translations/en.json (common, connection, email_input, email_login_modal,
//       connection_layout, mobile_auth)
// decentraland/auth is Apache-2.0.
// The sign-in page's English copy, word for word, under the upstream keys. The mobile handoff's confirmation and
// failure lines, which upstream doesn't have, are this site's own, under `mobile_handoff`.

const COPY = {
  "common.try_again": "Try Again",
  "clock_sync_modal.title": "Device Clock Out of Sync",
  "clock_sync_modal.message":
    "Please update your computer's time settings to the correct local time to avoid server timeout issues.",
  "clock_sync_modal.continue_to_site": "Continue to site",
  "clock_sync_modal.continue": "Continue",
  "connection.title": "Log in or Sign up to Jump In",
  "connection.title_new_user": "Create an Account to Jump In",
  "login.already_have_account": "Already have an account?",
  "login.sign_in": "Sign In",
  "connection.continue_with": "Continue with {provider}",
  "connection.more_options": "More Options",
  "connection.or_continue_with": "or continue with",
  "connection.metamask_not_installed":
    "You need to install the MetaMask Browser Extension to proceed. Please install it and try again.",
  "email_input.recommended": "Recommended",
  "email_input.placeholder": "Enter Your Email",
  "email_input.next": "NEXT",
  "email_input.validation_error": "Enter A Valid Email Address",
  "email_login_modal.title": "Enter verification code",
  "email_login_modal.subtitle_prefix": "One time password sent to ",
  "email_login_modal.subtitle_suffix": ". Please enter the code below to complete verification.",
  "email_login_modal.verifying": "Verifying...",
  "email_login_modal.resend_code": "Resend Code",
  "email_login_modal.didnt_get_email": "Didn't get an email? ",
  "email_login_modal.back": "BACK",
  "email_login_modal.enter_complete_code": "Please enter the complete verification code",
  "email_login_modal.invalid_or_expired": "The code is invalid or expired. Please resend code",
  "email_login_modal.failed_verify": "Failed to verify the code. Please check and try again.",
  "email_login_modal.failed_resend": "Failed to resend verification code",
  "email_login_modal.network_error": "Unable to connect. Please check your internet connection and try again.",
  "login.errors.network_error": "Unable to connect. Please check your internet connection and try again.",
  "login.errors.failed_send_code": "Failed to send verification code. Please try again.",
  "login.errors.invalid_email": "The email address is invalid. Please check and try again.",
  "connection_layout.error":
    "You did not confirm this action in your digital wallet extension. To continue, please try again.",
  "connection_layout.error_locked_wallet":
    "Your wallet is currently locked. To continue, please unlock your wallet and try again.",
  "connection_layout.error_wallet_signature_unsupported":
    "Your wallet can't sign the Decentraland login request. To continue, please connect with a different wallet.",
  "connection_layout.error_connection_failed":
    "We couldn't complete the connection to your wallet. To continue, please try again.",
  "connection_layout.waiting_for_signature": "Confirm in your digital wallet extension to continue.",
  "connection_layout.validating_sign_in": "Just a moment, we're verifying your login credentials...",
  "connection_layout.loading_magic": "Redirecting...",
  "connection_layout.error_generic": "Something went wrong. Please try again.",
  "connection_layout.error_contact_support": "Or contact support with the following error message:",
  "mobile_auth.sign_in_successful": "Sign In Successful",
  "mobile_auth.redirect_countdown": "You will be redirected to\n{explorerText} in {countdown}...",
  "mobile_auth.redirecting": "Redirecting to {explorerText}...",
  "mobile_auth.return_to": "Return to {explorerText}",
  "mobile_auth.could_not_open": "Could not open {explorerText}",
  "mobile_auth.app_not_launched":
    "The application could not be launched. Please make sure {explorerText} is installed and try again.",
  "mobile_handoff.title": "Sign in to the {explorerText}",
  "mobile_handoff.signed_in_as": "You signed in as:",
  "mobile_handoff.confirm":
    "Continue only if you started this sign-in in the {explorerText} on this phone: it signs the app in with this account.",
  "mobile_handoff.continue": "Continue",
  "mobile_handoff.use_another_account": "Use another account",
  "mobile_handoff.posting": "Getting your session ready for the {explorerText}.",
  "mobile_handoff.post_failed_title": "Couldn\u2019t complete the sign-in",
  "mobile_handoff.post_failed": "Something went wrong handing your sign-in to the app.",
  "mobile_handoff.unknown_error": "Unknown error",
  "mobile_handoff.try_again": "Try again",
  "mobile_handoff.sign_in_again": "Sign in again",
  "mobile_handoff.framed": "Open this page in its own tab to sign in.",
} as const;

export type CopyKey = keyof typeof COPY;

export function t(key: CopyKey, values?: Record<string, string>): string {
  const text: string = COPY[key];
  return values ? text.replace(/\{(\w+)\}/g, (m, name: string) => values[name] ?? m) : text;
}
