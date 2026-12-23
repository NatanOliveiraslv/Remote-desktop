import { useState, useMemo } from "react";
import type { FormEvent } from "react";
import { GOOGLE_LOGIN_URL } from "../api/auth";
import { useAuth } from "../auth/auth-context";
import { GoogleIcon, OrbitaLogo, OrbitRings } from "./icons";
import { ThemeToggle } from "./ThemeToggle";

type Mode = "signin" | "signup";

interface PasswordRule {
  label: string;
  test: (pw: string) => boolean;
}

const PASSWORD_RULES: PasswordRule[] = [
  { label: "Pelo menos 8 caracteres", test: (pw) => pw.length >= 8 },
  { label: "Uma letra maiúscula (A–Z)", test: (pw) => /[A-Z]/.test(pw) },
  { label: "Uma letra minúscula (a–z)", test: (pw) => /[a-z]/.test(pw) },
  { label: "Um número (0–9)", test: (pw) => /\d/.test(pw) },
  {
    label: "Um caractere especial (!@#$%…)",
    test: (pw) => /[!@#$%^&*()_+\-=[\]{};':"\\|,.<>/?]/.test(pw),
  },
];

export function LoginPage() {
  const auth = useAuth();

  const [mode, setMode] = useState<Mode>("signin");
  const [firstName, setFirstName] = useState("");
  const [lastName, setLastName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [passwordTouched, setPasswordTouched] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const isSignup = mode === "signup";

  const passwordRuleResults = useMemo(
    () => PASSWORD_RULES.map((rule) => ({ ...rule, valid: rule.test(password) })),
    [password]
  );

  const passwordValid = passwordRuleResults.every((r) => r.valid);

  function switchMode() {
    setMode(isSignup ? "signin" : "signup");
    setPassword("");
    setPasswordTouched(false);
    setError(null);
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting) return;

    if (isSignup && !passwordValid) {
      setPasswordTouched(true);
      return;
    }

    setSubmitting(true);
    setError(null);

    try {
      if (isSignup) {
        await auth.signUp({
          firstName: firstName.trim(),
          lastName: lastName.trim(),
          email: email.trim(),
          password,
        });
      } else {
        await auth.signIn(email.trim(), password);
      }
      // Em caso de sucesso a tela troca sozinha para a lista de computadores.
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Não foi possível concluir. Tente novamente."
      );
      setSubmitting(false);
    }
  }

  return (
    <main className="login-page">
      <OrbitRings className="login-rings" />

      <div className="login-theme">
        <ThemeToggle />
      </div>

      <div className="login-hero">
        <OrbitaLogo size={44} />
        <h1 className="login-headline">
          Seu PC,
          <br />
          de onde você
          <br />
          estiver.
        </h1>
        <p className="login-sub">
          Entre e caia direto na área de trabalho do seu computador.
        </p>
      </div>

      <div className="login-card">
        <h2>{isSignup ? "Criar conta" : "Entrar"}</h2>
        <p className="login-card-sub">
          {isSignup ? "Crie sua conta do Órbita" : "Use sua conta do Órbita"}
        </p>

        {auth.notice && !error && <div className="notice">{auth.notice}</div>}

        <form className="form" onSubmit={handleSubmit}>
          {isSignup && (
            <div className="form-row">
              <label className="field">
                Nome
                <input
                  type="text"
                  autoComplete="given-name"
                  placeholder="Maria"
                  required
                  value={firstName}
                  onChange={(e) => setFirstName(e.target.value)}
                />
              </label>

              <label className="field">
                Sobrenome
                <input
                  type="text"
                  autoComplete="family-name"
                  placeholder="Silva"
                  required
                  value={lastName}
                  onChange={(e) => setLastName(e.target.value)}
                />
              </label>
            </div>
          )}

          <label className="field">
            E-mail
            <input
              type="email"
              autoComplete="email"
              placeholder="voce@email.com"
              required
              value={email}
              onChange={(e) => setEmail(e.target.value)}
            />
          </label>

          <label className="field">
            Senha
            <input
              type="password"
              autoComplete={isSignup ? "new-password" : "current-password"}
              placeholder={isSignup ? "Crie uma senha" : "Sua senha"}
              required
              value={password}
              onChange={(e) => {
                setPassword(e.target.value);
                if (!passwordTouched && e.target.value.length > 0) {
                  setPasswordTouched(true);
                }
              }}
            />
          </label>

          {isSignup && (passwordTouched || !passwordValid) && password.length > 0 && (
            <ul className="password-rules" aria-label="Requisitos da senha">
              {passwordRuleResults.map((rule) => (
                <li
                  key={rule.label}
                  className={`password-rule ${rule.valid ? "password-rule--ok" : "password-rule--fail"}`}
                >
                  <span className="password-rule-icon" aria-hidden="true">
                    {rule.valid ? "✓" : "✗"}
                  </span>
                  {rule.label}
                </li>
              ))}
            </ul>
          )}

          {error && (
            <div className="notice notice-error" role="alert">
              {error}
            </div>
          )}

          <button
            type="submit"
            className="btn btn-block btn-primary"
            disabled={submitting}
          >
            {submitting
              ? isSignup
                ? "Criando conta…"
                : "Entrando…"
              : isSignup
                ? "Criar conta"
                : "Entrar"}
          </button>
        </form>

        {/* O login com Google é uma navegação completa: o fluxo é externo. */}
        <button
          type="button"
          className="btn btn-block btn-google"
          onClick={() => window.location.assign(GOOGLE_LOGIN_URL)}
        >
          <GoogleIcon size={22} />
          Continuar com Google
        </button>

        <p className="login-footer">
          {isSignup ? "Já tem uma conta? " : "Ainda não tem conta? "}
          <button type="button" className="link-button" onClick={switchMode}>
            {isSignup ? "Entrar" : "Criar conta"}
          </button>
        </p>
      </div>
    </main>
  );
}
