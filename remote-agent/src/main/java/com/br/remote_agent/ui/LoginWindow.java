package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Component;
import java.awt.Dimension;
import java.awt.FlowLayout;

import javax.swing.Box;
import javax.swing.BoxLayout;
import javax.swing.JButton;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JPanel;
import javax.swing.JPasswordField;
import javax.swing.JTextField;
import javax.swing.SwingUtilities;

/**
 * First-access login screen (issue #9). No server field: the address is
 * fixed in code. Collects e-mail/password or starts the Google flow; all
 * network work happens in the controller, never on the EDT.
 */
public final class LoginWindow {

    public interface Listener {
        void onSignIn(String email, String password);

        void onGoogleSignIn();

        void onCreateAccount();

        void onClose();
    }

    private final JFrame frame;
    private final JTextField emailField = Theme.textField("");
    private final JPasswordField passwordField = Theme.passwordField();
    private final JButton signInButton = Theme.primaryButton("Entrar");
    private final JButton googleButton = Theme.googleButton();
    private final JLabel errorLabel = Theme.muted("");
    private final JLabel statusLabel = Theme.muted("");

    public LoginWindow(Listener listener) {
        frame = Theme.window("Remote Agent", 380);
        frame.addWindowListener(new java.awt.event.WindowAdapter() {
            @Override
            public void windowClosing(java.awt.event.WindowEvent e) {
                listener.onClose();
            }
        });

        JPanel content = Theme.panel();
        content.setLayout(new BoxLayout(content, BoxLayout.Y_AXIS));
        content.setBorder(javax.swing.BorderFactory.createEmptyBorder(22, 22, 22, 22));

        JPanel header = Theme.panel();
        header.setLayout(new FlowLayout(FlowLayout.LEFT, 12, 0));
        JPanel titles = Theme.panel();
        titles.setLayout(new BoxLayout(titles, BoxLayout.Y_AXIS));
        titles.add(Theme.title("Remote Agent"));
        titles.add(Theme.muted("Entre para cadastrar este computador"));
        header.add(Theme.logoMark(Theme.LogoKind.MONITOR));
        header.add(titles);
        header.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(header);
        content.add(Box.createVerticalStrut(18));

        content.add(left(Theme.fieldLabel("E-mail")));
        content.add(Box.createVerticalStrut(6));
        content.add(stretch(emailField));
        content.add(Box.createVerticalStrut(14));
        content.add(left(Theme.fieldLabel("Senha")));
        content.add(Box.createVerticalStrut(6));
        content.add(stretch(passwordField));

        errorLabel.setForeground(new java.awt.Color(255, 180, 180));
        errorLabel.setVisible(false);
        content.add(Box.createVerticalStrut(12));
        content.add(left(errorLabel));

        content.add(Box.createVerticalStrut(16));
        content.add(stretch(signInButton));
        content.add(Box.createVerticalStrut(14));
        content.add(divider());
        content.add(Box.createVerticalStrut(14));
        content.add(stretch(googleButton));
        content.add(Box.createVerticalStrut(12));
        statusLabel.setAlignmentX(Component.LEFT_ALIGNMENT);
        statusLabel.setMaximumSize(new Dimension(336, 40));
        content.add(statusLabel);
        content.add(Box.createVerticalStrut(6));
        JLabel createAccount = Theme.link("Não tem conta? Criar conta", listener::onCreateAccount);
        createAccount.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(createAccount);

        signInButton.addActionListener(e -> listener.onSignIn(
                emailField.getText().trim(), new String(passwordField.getPassword())));
        passwordField.addActionListener(e -> signInButton.doClick());
        googleButton.addActionListener(e -> listener.onGoogleSignIn());

        frame.setContentPane(content);
        Theme.fit(frame);
    }

    public void show() {
        SwingUtilities.invokeLater(() -> {
            frame.setVisible(true);
            emailField.requestFocusInWindow();
        });
    }

    public void hide() {
        SwingUtilities.invokeLater(() -> frame.setVisible(false));
    }

    public void dispose() {
        SwingUtilities.invokeLater(frame::dispose);
    }

    public void setBusy(boolean busy, String status) {
        SwingUtilities.invokeLater(() -> {
            signInButton.setEnabled(!busy);
            googleButton.setEnabled(!busy);
            emailField.setEnabled(!busy);
            passwordField.setEnabled(!busy);
            statusLabel.setText(status != null && !status.isBlank()
                    ? "<html><body style='width:330px'>" + escape(status) + "</body></html>" : "");
            if (busy) {
                errorLabel.setVisible(false);
            }
            Theme.refit(frame);
        });
    }

    public void showError(String message) {
        SwingUtilities.invokeLater(() -> {
            errorLabel.setText("<html><body style='width:300px'>" + escape(message) + "</body></html>");
            errorLabel.setVisible(true);
            Theme.refit(frame);
        });
    }

    private JPanel divider() {
        JPanel panel = Theme.panel();
        panel.setLayout(new java.awt.GridBagLayout());
        java.awt.GridBagConstraints line = new java.awt.GridBagConstraints();
        line.fill = java.awt.GridBagConstraints.HORIZONTAL;
        line.weightx = 1;
        line.insets = new java.awt.Insets(0, 0, 0, 10);
        JPanel leftLine = new JPanel();
        leftLine.setBackground(Theme.BORDER);
        leftLine.setPreferredSize(new Dimension(10, 1));
        panel.add(leftLine, line);
        panel.add(Theme.muted("ou"), new java.awt.GridBagConstraints());
        line.insets = new java.awt.Insets(0, 10, 0, 0);
        JPanel rightLine = new JPanel();
        rightLine.setBackground(Theme.BORDER);
        rightLine.setPreferredSize(new Dimension(10, 1));
        panel.add(rightLine, line);
        panel.setAlignmentX(Component.LEFT_ALIGNMENT);
        panel.setMaximumSize(new Dimension(Integer.MAX_VALUE, 16));
        return panel;
    }

    private static Component left(Component component) {
        if (component instanceof javax.swing.JComponent jc) {
            jc.setAlignmentX(Component.LEFT_ALIGNMENT);
        }
        return component;
    }

    private static Component stretch(javax.swing.JComponent component) {
        component.setAlignmentX(Component.LEFT_ALIGNMENT);
        component.setMaximumSize(new Dimension(Integer.MAX_VALUE, component.getPreferredSize().height));
        return component;
    }

    private static String escape(String text) {
        return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;");
    }
}
