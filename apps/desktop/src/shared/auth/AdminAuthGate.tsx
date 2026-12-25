import { useState, type FormEvent, type ReactNode } from "react";
import { Button } from "../ui/Button";
import { FormField, SecretTextInput } from "../ui/FormControls";
import { adminAuthStore, useAdminAuth } from "./adminAuth";
import styles from "./AdminAuthGate.module.scss";

export function AdminAuthGate({
  onAuthenticated,
  children,
}: {
  onAuthenticated: () => void;
  children: ReactNode;
}) {
  const auth = useAdminAuth();
  const [token, setToken] = useState("");

  if (!auth.checked) {
    return (
      <main className={styles.backdrop}>
        <span className={styles.loading}>{t("Loading...")}</span>
      </main>
    );
  }

  if (!auth.required || auth.authenticated) {
    return children;
  }

  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!token.trim() || auth.busy) return;
    const ok = await adminAuthStore.login(token.trim());
    if (ok) {
      setToken("");
      onAuthenticated();
    }
  };

  return (
    <main className={styles.backdrop}>
      <section className={styles.panel} aria-label={t("Keybridge Web Console")}>
        <header className={styles.header}>
          <h1>Keybridge</h1>
          <p>{t("Enter your admin access token to manage providers, models, and server settings.")}</p>
        </header>
        <form className={styles.form} onSubmit={(event) => void submit(event)}>
          <FormField label={t("Access token")}>
            <SecretTextInput
              autoFocus
              autoComplete="current-password"
              value={token}
              placeholder={t("Paste CURSOR_ADMIN_TOKEN")}
              disabled={auth.busy}
              onChange={(event) => setToken(event.target.value)}
            />
          </FormField>
          {auth.error && <p className={styles.error} role="alert">{auth.error}</p>}
          <Button
            className={styles.submit}
            variant="primary"
            type="submit"
            disabled={auth.busy || !token.trim()}
          >
            {auth.busy ? t("Signing in...") : t("Sign in")}
          </Button>
        </form>
      </section>
    </main>
  );
}
