package com.br.remote_agent.ui;

import java.awt.BorderLayout;
import java.awt.Component;
import java.awt.Dimension;
import java.awt.FlowLayout;
import java.util.function.Consumer;

import javax.swing.Box;
import javax.swing.BoxLayout;
import javax.swing.JButton;
import javax.swing.JDialog;
import javax.swing.JFrame;
import javax.swing.JLabel;
import javax.swing.JOptionPane;
import javax.swing.JPanel;
import javax.swing.JPasswordField;
import javax.swing.JTextField;
import javax.swing.SwingUtilities;

import com.br.remote_agent.config.AgentSettings;
import com.br.remote_agent.config.QualityPreset;
import com.br.remote_agent.security.SessionSecurityGuard;

/**
 * Settings screen (issue #9): Geral / Transmissão / Segurança, in the
 * approved model and without any server field. Edits a copy of the values
 * and only persists on Salvar (through the controller).
 *
 * Notes: the computer name is read-only here because renaming on the server
 * is issue #21; "Iniciar com o Windows" (#18) and "Atualizar
 * automaticamente" (#27) are stored preferences whose implementation lands
 * with those issues.
 */
public final class SettingsWindow {

    /** Values edited on screen, handed to the controller on save. */
    public record EditedSettings(
            boolean startWithSystem,
            boolean autoUpdate,
            QualityPreset qualityPreset,
            boolean unattendedEnabled,
            String unattendedPinHash,
            int consentTimeoutSeconds,
            int inactivityTimeoutSeconds) {
    }

    private final JFrame frame;
    private final Theme.ToggleSwitch startWithSystemToggle;
    private final Theme.ToggleSwitch autoUpdateToggle;
    private final Theme.SegmentedControl qualityControl;
    private final Theme.ToggleSwitch unattendedToggle;
    private final DurationField consentTimeoutField;
    private final DurationField inactivityTimeoutField;
    private String pinHash;

    public SettingsWindow(AgentSettings settings, Consumer<EditedSettings> onSave, Runnable onClose) {
        frame = Theme.window("Configurações — Remote Agent", 460);
        frame.addWindowListener(new java.awt.event.WindowAdapter() {
            @Override
            public void windowClosing(java.awt.event.WindowEvent e) {
                frame.dispose();
                onClose.run();
            }
        });

        JPanel content = Theme.panel();
        content.setLayout(new BoxLayout(content, BoxLayout.Y_AXIS));
        content.setBorder(javax.swing.BorderFactory.createEmptyBorder(22, 22, 22, 22));

        // --- Geral ---
        content.add(left(Theme.section("Geral")));
        content.add(Box.createVerticalStrut(12));
        content.add(left(Theme.fieldLabel("Nome do computador")));
        content.add(Box.createVerticalStrut(6));
        JTextField nameField = Theme.textField(settings.computerName());
        nameField.setEditable(false);
        nameField.setForeground(Theme.MUTED);
        content.add(stretch(nameField));
        content.add(Box.createVerticalStrut(6));
        content.add(left(Theme.muted("Para renomear, use o menu do computador no client.")));

        startWithSystemToggle = new Theme.ToggleSwitch(settings.startWithSystem());
        content.add(optionRow("Iniciar com o Windows",
                "Abre o agent sozinho ao ligar o PC", startWithSystemToggle));
        autoUpdateToggle = new Theme.ToggleSwitch(settings.autoUpdate());
        content.add(optionRow("Atualizar automaticamente",
                "Baixa e instala novas versões do agent", autoUpdateToggle));

        // --- Transmissão ---
        content.add(Box.createVerticalStrut(20));
        content.add(left(Theme.section("Transmissão")));
        QualityPreset current = settings.qualityPreset();
        qualityControl = new Theme.SegmentedControl(
                new String[] {"Baixa", "Média", "Alta"}, current.ordinal());
        content.add(optionRow("Qualidade da tela",
                "Ajusta resolução e fluidez da transmissão", qualityControl));

        // --- Segurança ---
        content.add(Box.createVerticalStrut(20));
        content.add(left(Theme.section("Segurança")));
        unattendedToggle = new Theme.ToggleSwitch(settings.unattendedEnabled());
        content.add(optionRow("Acesso sem aprovação (PIN)",
                "Conecta sem pedir permissão, digitando o PIN no client", unattendedToggle));
        pinHash = settings.unattendedPinHash();
        // Unattended access without a PIN would let anyone connect: turning
        // it on with no PIN defined forces defining one right away, and
        // cancelling turns the option back off.
        unattendedToggle.addChangeListener(e -> {
            if (unattendedToggle.isSelected() && pinHash.isBlank()) {
                if (!promptNewPin()) {
                    unattendedToggle.setSelected(false);
                }
            }
        });
        JButton changePinButton = Theme.ghostButton("Alterar PIN");
        changePinButton.addActionListener(e -> promptNewPin());
        content.add(optionRow("PIN de acesso",
                pinHash.isBlank() ? "Nenhum PIN definido" : "Usado no acesso sem aprovação",
                changePinButton));

        consentTimeoutField = new DurationField(settings.consentTimeoutSeconds());
        content.add(optionRow("Tempo para aceitar conexão",
                "Depois disso, o pedido é recusado", consentTimeoutField));
        inactivityTimeoutField = new DurationField(settings.inactivityTimeoutSeconds());
        content.add(optionRow("Encerrar sessão inativa",
                "Sem uso, a sessão é encerrada", inactivityTimeoutField));

        content.add(Box.createVerticalStrut(22));
        JPanel buttons = Theme.panel();
        buttons.setLayout(new FlowLayout(FlowLayout.RIGHT, 10, 0));
        JButton cancelButton = Theme.ghostButton("Cancelar");
        cancelButton.addActionListener(e -> {
            frame.dispose();
            onClose.run();
        });
        JButton saveButton = Theme.primaryButton("Salvar");
        saveButton.addActionListener(e -> {
            EditedSettings edited = collectEdited();
            if (edited != null) {
                frame.dispose();
                onSave.accept(edited);
            }
        });
        buttons.add(cancelButton);
        buttons.add(saveButton);
        buttons.setAlignmentX(Component.LEFT_ALIGNMENT);
        buttons.setMaximumSize(new Dimension(Integer.MAX_VALUE, 44));
        content.add(buttons);

        frame.setContentPane(content);
        Theme.fit(frame);
    }

    public void show() {
        SwingUtilities.invokeLater(() -> frame.setVisible(true));
    }

    public void disposeWindow() {
        SwingUtilities.invokeLater(frame::dispose);
    }

    private EditedSettings collectEdited() {
        Integer consent = consentTimeoutField.totalSeconds();
        Integer inactivity = inactivityTimeoutField.totalSeconds();
        if (consent == null || consent < 5 || consent > 120) {
            error("Tempo para aceitar conexão deve ser entre 5 segundos e 2 minutos.");
            return null;
        }
        if (inactivity == null || inactivity < 60 || inactivity > 86400) {
            error("Encerrar sessão inativa deve ser entre 1 minuto e 24 horas.");
            return null;
        }
        if (unattendedToggle.isSelected() && pinHash.isBlank()) {
            error("Defina um PIN antes de ligar o acesso sem aprovação.");
            return null;
        }
        return new EditedSettings(
                startWithSystemToggle.isSelected(),
                autoUpdateToggle.isSelected(),
                QualityPreset.values()[qualityControl.selectedIndex()],
                unattendedToggle.isSelected(),
                pinHash,
                consent,
                inactivity);
    }

    /** Returns true when a PIN was defined. */
    private boolean promptNewPin() {
        JPasswordField pinField = Theme.passwordField();
        JPasswordField confirmField = Theme.passwordField();

        JDialog dialog = new JDialog(frame, "Alterar PIN", true);
        dialog.getContentPane().setBackground(Theme.BG);
        dialog.setResizable(false);

        JPanel wrapper = Theme.panel();
        wrapper.setLayout(new BoxLayout(wrapper, BoxLayout.Y_AXIS));
        wrapper.setBorder(javax.swing.BorderFactory.createEmptyBorder(20, 20, 20, 20));

        wrapper.add(left(Theme.fieldLabel("Novo PIN (4 a 8 dígitos)")));
        wrapper.add(Box.createVerticalStrut(6));
        wrapper.add(stretch(pinField));
        wrapper.add(Box.createVerticalStrut(12));
        wrapper.add(left(Theme.fieldLabel("Repita o PIN")));
        wrapper.add(Box.createVerticalStrut(6));
        wrapper.add(stretch(confirmField));
        wrapper.add(Box.createVerticalStrut(18));

        boolean[] defined = {false};
        JPanel buttons = Theme.panel();
        buttons.setLayout(new java.awt.GridLayout(1, 2, 10, 0));
        JButton cancel = Theme.ghostButton("Cancelar");
        cancel.addActionListener(e -> dialog.dispose());
        JButton save = Theme.primaryButton("Salvar PIN");
        save.addActionListener(e -> {
            String pin = new String(pinField.getPassword());
            String confirm = new String(confirmField.getPassword());
            if (!pin.matches("\\d{4,8}")) {
                error(dialog, "O PIN deve ter de 4 a 8 dígitos.");
                return;
            }
            if (!pin.equals(confirm)) {
                error(dialog, "Os PINs não conferem.");
                return;
            }
            pinHash = SessionSecurityGuard.hashPin(pin);
            defined[0] = true;
            dialog.dispose();
        });
        buttons.add(cancel);
        buttons.add(save);
        buttons.setAlignmentX(Component.LEFT_ALIGNMENT);
        buttons.setMaximumSize(new Dimension(Integer.MAX_VALUE, 44));
        wrapper.add(buttons);

        dialog.setContentPane(wrapper);
        dialog.pack();
        java.awt.Insets insets = dialog.getInsets();
        dialog.setSize(340 + insets.left + insets.right, dialog.getHeight());
        dialog.setLocationRelativeTo(frame);
        javax.swing.SwingUtilities.invokeLater(pinField::requestFocusInWindow);
        dialog.setVisible(true);
        return defined[0];
    }

    private void error(String message) {
        error(frame, message);
    }

    private void error(Component parent, String message) {
        JOptionPane.showMessageDialog(parent, message, "Configurações", JOptionPane.WARNING_MESSAGE);
    }

    private JPanel optionRow(String title, String description, Component control) {
        JPanel row = Theme.panel();
        row.setLayout(new BorderLayout(14, 0));
        row.setBorder(javax.swing.BorderFactory.createCompoundBorder(
                javax.swing.BorderFactory.createMatteBorder(0, 0, 1, 0, new java.awt.Color(34, 42, 51)),
                javax.swing.BorderFactory.createEmptyBorder(12, 0, 12, 0)));
        JPanel lines = Theme.panel();
        lines.setLayout(new BoxLayout(lines, BoxLayout.Y_AXIS));
        JLabel titleLabel = Theme.label(title);
        titleLabel.setFont(Theme.FONT_BOLD);
        lines.add(titleLabel);
        lines.add(Theme.muted(description));
        row.add(lines, BorderLayout.CENTER);
        row.add(control, BorderLayout.EAST);
        row.setAlignmentX(Component.LEFT_ALIGNMENT);
        row.setMaximumSize(new Dimension(Integer.MAX_VALUE, 68));
        return row;
    }

    /**
     * Number + unit selector (segundos / minutos / horas), so the user
     * never types the unit. Shows the current value in the largest unit
     * that divides it evenly.
     */
    private static final class DurationField extends JPanel {
        private static final String[] UNITS = {"segundos", "minutos", "horas"};
        private static final int[] FACTORS = {1, 60, 3600};

        private final JTextField numberField;
        private final javax.swing.JComboBox<String> unitBox;

        DurationField(int totalSeconds) {
            setLayout(new FlowLayout(FlowLayout.RIGHT, 6, 0));
            setBackground(Theme.BG);
            int unit = 0;
            int value = totalSeconds;
            for (int i = FACTORS.length - 1; i > 0; i--) {
                if (totalSeconds >= FACTORS[i] && totalSeconds % FACTORS[i] == 0) {
                    unit = i;
                    value = totalSeconds / FACTORS[i];
                    break;
                }
            }
            numberField = Theme.textField(String.valueOf(value));
            numberField.setPreferredSize(new Dimension(64, numberField.getPreferredSize().height));
            numberField.setHorizontalAlignment(JTextField.RIGHT);
            unitBox = new javax.swing.JComboBox<>(UNITS);
            unitBox.setSelectedIndex(unit);
            unitBox.setFont(Theme.FONT);
            unitBox.setBackground(Theme.SURFACE);
            unitBox.setForeground(Theme.TEXT);
            add(numberField);
            add(unitBox);
        }

        /** Total in seconds, or null when the number is not a positive integer. */
        Integer totalSeconds() {
            try {
                int value = Integer.parseInt(numberField.getText().trim());
                if (value <= 0) {
                    return null;
                }
                return value * FACTORS[unitBox.getSelectedIndex()];
            } catch (NumberFormatException e) {
                return null;
            }
        }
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
