"""The SDM845 SPMI owner's private grants and phone init line."""

OWNER_GRANTS = (
    'resource/qcom-spmi-core',
    'resource/qcom-spmi-channels',
    'resource/qcom-spmi-observer',
    'resource/qcom-spmi-intr',
    'resource/qcom-spmi-config',
    'resource/qcom-spmi-irq',
    'resource/qcom-spmi-reset',
    'resource/qcom-spmi-journal',
)


def owner_line(*clients):
    # spmid stays up through the disk drain and the bootloader reset request.
    return 'service spmid ' + ' '.join(f'@{name}={name}' for name in (*OWNER_GRANTS, *clients))
