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
import javax.swing.JTextField;
import javax.swing.SwingUtilities;

import com.br.remote_agent.config.AgentInfo;

/**
 * "Cadastrar computador" screen shown right after login (issue #9), in the
 * model approved by the user: name, detected OS, agent version, and the
 * automatic registration on confirm.
 */
public final class RegisterComputerWindow {

    public interface Listener {
        void onRegister(String computerName);

        void onUseAnotherAccount();

        void onClose();
    }

    private final JFrame frame;
    private final JTextField nameField;
    private final JButton registerButton = Theme.primaryButton("Cadastrar e conectar");
    private final JLabel errorLabel = Theme.muted("");
    private final JLabel statusLabel = Theme.muted("");

    public RegisterComputerWindow(String accountEmail, Listener listener) {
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
        titles.add(Theme.title("Cadastrar computador"));
        titles.add(Theme.muted("Conta: " + accountEmail));
        header.add(Theme.logoMark(Theme.LogoKind.COMPUTER));
        header.add(titles);
        header.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(header);
        content.add(Box.createVerticalStrut(18));

        content.add(left(Theme.fieldLabel("Nome deste computador")));
        content.add(Box.createVerticalStrut(6));
        nameField = Theme.textField(AgentInfo.defaultComputerName());
        content.add(stretch(nameField));
        content.add(Box.createVerticalStrut(8));
        content.add(left(Theme.muted("<html><body style='width:330px'>É assim que ele aparece na sua lista de computadores.</body></html>")));
        content.add(Box.createVerticalStrut(18));

        content.add(infoRow("Sistema operacional", AgentInfo.operatingSystem()));
        content.add(infoRow("Versão do agent", AgentInfo.VERSION));

        errorLabel.setForeground(new java.awt.Color(255, 180, 180));
        errorLabel.setVisible(false);
        content.add(Box.createVerticalStrut(12));
        content.add(left(errorLabel));

        content.add(Box.createVerticalStrut(18));
        content.add(stretch(registerButton));
        content.add(Box.createVerticalStrut(12));
        statusLabel.setAlignmentX(Component.LEFT_ALIGNMENT);
        statusLabel.setMaximumSize(new java.awt.Dimension(336, 40));
        content.add(statusLabel);
        content.add(Box.createVerticalStrut(6));
        JLabel another = Theme.link("Não é você? Usar outra conta", listener::onUseAnotherAccount);
        another.setAlignmentX(Component.LEFT_ALIGNMENT);
        content.add(another);

        registerButton.addActionListener(e -> listener.onRegister(nameField.getText().trim()));
        nameField.addActionListener(e -> registerButton.doClick());

        frame.setContentPane(content);
        Theme.fit(frame);
    }

    public void show() {
        SwingUtilities.invokeLater(() -> {
            frame.setVisible(true);
            nameField.requestFocusInWindow();
            nameField.selectAll();
        });
    }

    public void dispose() {
        SwingUtilities.invokeLater(frame::dispose);
    }

    public void setBusy(boolean busy, String status) {
        SwingUtilities.invokeLater(() -> {
            registerButton.setEnabled(!busy);
            nameField.setEnabled(!busy);
            statusLabel.setText(status != null && !status.isBlank()
                    ? "<html><body style='width:330px'>" + status + "</body></html>" : "");
            if (busy) {
                errorLabel.setVisible(false);
            }
            Theme.refit(frame);
        });
    }

    public void showError(String message) {
        SwingUtilities.invokeLater(() -> {
            errorLabel.setText("<html><body style='width:300px'>"
                    + message.replace("&", "&amp;").replace("<", "&lt;") + "</body></html>");
            errorLabel.setVisible(true);
            Theme.refit(frame);
        });
    }

    private JPanel infoRow(String key, String value) {
        JPanel row = Theme.panel();
        row.setLayout(new BorderLayout());
        row.setBorder(javax.swing.BorderFactory.createCompoundBorder(
                javax.swing.BorderFactory.createMatteBorder(0, 0, 1, 0, new java.awt.Color(34, 42, 51)),
                javax.swing.BorderFactory.createEmptyBorder(10, 0, 10, 0)));
        row.add(Theme.muted(key), BorderLayout.WEST);
        JLabel valueLabel = Theme.label(value);
        row.add(valueLabel, BorderLayout.EAST);
        row.setAlignmentX(Component.LEFT_ALIGNMENT);
        row.setMaximumSize(new Dimension(Integer.MAX_VALUE, 40));
        return row;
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
