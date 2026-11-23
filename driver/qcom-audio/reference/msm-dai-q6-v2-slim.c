/* OnePlus R11 techpack asoc/msm-dai-q6-v2.c, commit 2c2c0f1…. Excerpt: which SLIMbus
 * device each AFE SLIMbus port is configured for. Each line ends with its source line number. */

 /* msm-dai-q6-v2.c:1716 */
	dai_data->port_config.slim_sch.sb_cfg_minor_version = /* msm-dai-q6-v2.c:1717 */
				AFE_API_VERSION_SLIMBUS_CONFIG; /* msm-dai-q6-v2.c:1718 */
	dai_data->port_config.slim_sch.sample_rate = dai_data->rate; /* msm-dai-q6-v2.c:1719 */
	dai_data->port_config.slim_sch.num_channels = dai_data->channels; /* msm-dai-q6-v2.c:1720 */
 /* msm-dai-q6-v2.c:1721 */
	switch (dai->id) { /* msm-dai-q6-v2.c:1722 */
	case SLIMBUS_7_RX: /* msm-dai-q6-v2.c:1723 */
	case SLIMBUS_7_TX: /* msm-dai-q6-v2.c:1724 */
	case SLIMBUS_8_RX: /* msm-dai-q6-v2.c:1725 */
	case SLIMBUS_8_TX: /* msm-dai-q6-v2.c:1726 */
		dai_data->port_config.slim_sch.slimbus_dev_id = /* msm-dai-q6-v2.c:1727 */
			AFE_SLIMBUS_DEVICE_2; /* msm-dai-q6-v2.c:1728 */
		break; /* msm-dai-q6-v2.c:1729 */
	default: /* msm-dai-q6-v2.c:1730 */
		dai_data->port_config.slim_sch.slimbus_dev_id = /* msm-dai-q6-v2.c:1731 */
			AFE_SLIMBUS_DEVICE_1; /* msm-dai-q6-v2.c:1732 */
		break; /* msm-dai-q6-v2.c:1733 */
	} /* msm-dai-q6-v2.c:1734 */
 /* msm-dai-q6-v2.c:1735 */
	dev_dbg(dai->dev, "%s:slimbus_dev_id[%hu] bit_wd[%hu] format[%hu]\n" /* msm-dai-q6-v2.c:1736 */
