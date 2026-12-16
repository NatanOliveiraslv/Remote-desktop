package com.br.remote_agent.ui;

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
 * Create-account screen (issue #9): nome, sobrenome, e-mail e senha,
 * following the server rules. On success the controller signs in and
 * continues to computer registration.
 */
public final class CreateAccountWindow {

    public interface Listener {
        void onCreateAccount(String firstName, String lastName, String email, String password);

        void onBackToLogin();

        void onClose();
    }

    private final JFrame frame;
    private final JTextField firstNameField = Theme.textField("");
    private final JTextField lastNameField = Theme.textField("");
    private final JTextField emailField = Theme.textField("");
    private final JPasswordField passwordField = Theme.passwordField();
    private final JButton createButton = Theme.primaryButton("Criar conta e continuar");
    private final JLabel errorLabel = Theme.muted("");
    private final JLabel statusLabel = Theme.muted("");

    public CreateAccountWindow(Listener listener) {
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
        titles.add(Theme.title("Criar conta"));
        titles.add(Theme.muted("Depois você cadastra este computador"));
        header.add(Theme.logoMark(Theme.LogoKind.MONITOR));
        header.add(titles);
        header.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(header);
        content.add(Box.createVerticalStrut(18));

        content.add(left(Theme.fieldLabel("Nome")));
        content.add(Box.createVerticalStrut(6));
        content.add(stretch(firstNameField));
        content.add(Box.createVerticalStrut(14));
        content.add(left(Theme.fieldLabel("Sobrenome")));
        content.add(Box.createVerticalStrut(6));
        content.add(stretch(lastNameField));
        content.add(Box.createVerticalStrut(14));
        content.add(left(Theme.fieldLabel("E-mail")));
        content.add(Box.createVerticalStrut(6));
        content.add(stretch(emailField));
        content.add(Box.createVerticalStrut(14));
        content.add(left(Theme.fieldLabel("Senha")));
        content.add(Box.createVerticalStrut(6));
        content.add(stretch(passwordField));
        content.add(Box.createVerticalStrut(6));
        JLabel hint = Theme.muted("<html><body style='width:330px'>Mínimo de 8 caracteres, "
                + "com maiúscula, minúscula, número e caractere especial.</body></html>");
        hint.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(hint);

        errorLabel.setForeground(new java.awt.Color(255, 180, 180));
        errorLabel.setVisible(false);
        content.add(Box.createVerticalStrut(12));
        content.add(left(errorLabel));

        content.add(Box.createVerticalStrut(16));
        content.add(stretch(createButton));
        content.add(Box.createVerticalStrut(12));
        statusLabel.setAlignmentX(Component.LEFT_ALIGNMENT);
        statusLabel.setMaximumSize(new Dimension(336, 40));
        content.add(statusLabel);
        content.add(Box.createVerticalStrut(6));
        JLabel back = Theme.link("Já tem conta? Entrar", listener::onBackToLogin);
        back.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(back);

        createButton.addActionListener(e -> listener.onCreateAccount(
                firstNameField.getText().trim(),
                lastNameField.getText().trim(),
                emailField.getText().trim(),
                new String(passwordField.getPassword())));
        passwordField.addActionListener(e -> createButton.doClick());

        frame.setContentPane(content);
        Theme.fit(frame);
    }

    public void show() {
        SwingUtilities.invokeLater(() -> {
            frame.setVisible(true);
            firstNameField.requestFocusInWindow();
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
            createButton.setEnabled(!busy);
            firstNameField.setEnabled(!busy);
            lastNameField.setEnabled(!busy);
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
            errorLabel.setText("<html><body style='width:330px'>" + escape(message) + "</body></html>");
            errorLabel.setVisible(true);
            Theme.refit(frame);
        });
    }

    private static String escape(String text) {
        return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;");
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
}
