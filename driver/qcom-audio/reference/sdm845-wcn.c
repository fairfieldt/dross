/* OnePlus R11 techpack asoc/sdm845.c, commit 2c2c0f109ba2a45d60f95155bea1c3ab9524188c.
 * Excerpt: the WCN (Bluetooth) machine-driver channel map and DAI links. Each line ends with
 * its source line number; the file is GPL-2.0, as this crate is. */

done: /* sdm845.c:4215 */
	codec_reg_done = true; /* sdm845.c:4216 */
	return 0; /* sdm845.c:4217 */
 /* sdm845.c:4218 */
err: /* sdm845.c:4219 */
	return ret; /* sdm845.c:4220 */
} /* sdm845.c:4221 */
 /* sdm845.c:4222 */
static int msm_wcn_init(struct snd_soc_pcm_runtime *rtd) /* sdm845.c:4223 */
{ /* sdm845.c:4224 */
	unsigned int rx_ch[WCN_CDC_SLIM_RX_CH_MAX] = {157, 158}; /* sdm845.c:4225 */
	unsigned int tx_ch[WCN_CDC_SLIM_TX_CH_MAX]  = {159, 160, 161}; /* sdm845.c:4226 */
	struct snd_soc_dai *codec_dai = rtd->codec_dai; /* sdm845.c:4227 */
 /* sdm845.c:4228 */
	return snd_soc_dai_set_channel_map(codec_dai, ARRAY_SIZE(tx_ch), /* sdm845.c:4229 */
					   tx_ch, ARRAY_SIZE(rx_ch), rx_ch); /* sdm845.c:4230 */
} /* sdm845.c:4231 */
 /* sdm845.c:4232 */
static void *def_tavil_mbhc_cal(void) /* sdm845.c:4233 */
{ /* sdm845.c:4234 */
	void *tavil_wcd_cal; /* sdm845.c:4235 */
	struct wcd_mbhc_btn_detect_cfg *btn_cfg; /* sdm845.c:4236 */
	u16 *btn_high; /* sdm845.c:4237 */
 /* sdm845.c:4238 */
	tavil_wcd_cal = kzalloc(WCD_MBHC_CAL_SIZE(WCD_MBHC_DEF_BUTTONS, /* sdm845.c:4239 */
				WCD9XXX_MBHC_DEF_RLOADS), GFP_KERNEL); /* sdm845.c:4240 */

	} /* sdm845.c:4415 */
 /* sdm845.c:4416 */
err: /* sdm845.c:4417 */
	return ret; /* sdm845.c:4418 */
} /* sdm845.c:4419 */
 /* sdm845.c:4420 */
static int msm_wcn_hw_params(struct snd_pcm_substream *substream, /* sdm845.c:4421 */
			     struct snd_pcm_hw_params *params) /* sdm845.c:4422 */
{ /* sdm845.c:4423 */
	struct snd_soc_pcm_runtime *rtd = substream->private_data; /* sdm845.c:4424 */
	struct snd_soc_dai *codec_dai = rtd->codec_dai; /* sdm845.c:4425 */
	struct snd_soc_dai *cpu_dai = rtd->cpu_dai; /* sdm845.c:4426 */
	struct snd_soc_dai_link *dai_link = rtd->dai_link; /* sdm845.c:4427 */
	u32 rx_ch[WCN_CDC_SLIM_RX_CH_MAX], tx_ch[WCN_CDC_SLIM_TX_CH_MAX]; /* sdm845.c:4428 */
	u32 rx_ch_cnt = 0, tx_ch_cnt = 0; /* sdm845.c:4429 */
	int ret; /* sdm845.c:4430 */
 /* sdm845.c:4431 */
	dev_dbg(rtd->dev, "%s: %s_tx_dai_id_%d\n", __func__, /* sdm845.c:4432 */
		 codec_dai->name, codec_dai->id); /* sdm845.c:4433 */
	ret = snd_soc_dai_get_channel_map(codec_dai, /* sdm845.c:4434 */
				 &tx_ch_cnt, tx_ch, &rx_ch_cnt, rx_ch); /* sdm845.c:4435 */
	if (ret) { /* sdm845.c:4436 */
		dev_err(rtd->dev, /* sdm845.c:4437 */
			"%s: failed to get BTFM codec chan map\n, err:%d\n", /* sdm845.c:4438 */
			__func__, ret); /* sdm845.c:4439 */
		goto err; /* sdm845.c:4440 */
	} /* sdm845.c:4441 */
 /* sdm845.c:4442 */
	dev_dbg(rtd->dev, "%s: tx_ch_cnt(%d) BE id %d\n", /* sdm845.c:4443 */
		__func__, tx_ch_cnt, dai_link->id); /* sdm845.c:4444 */
 /* sdm845.c:4445 */
	ret = snd_soc_dai_set_channel_map(cpu_dai, /* sdm845.c:4446 */
					  tx_ch_cnt, tx_ch, rx_ch_cnt, rx_ch); /* sdm845.c:4447 */
	if (ret) /* sdm845.c:4448 */
		dev_err(rtd->dev, "%s: failed to set cpu chan map, err:%d\n", /* sdm845.c:4449 */
			__func__, ret); /* sdm845.c:4450 */
 /* sdm845.c:4451 */
err: /* sdm845.c:4452 */
	return ret; /* sdm845.c:4453 */
} /* sdm845.c:4454 */
 /* sdm845.c:4455 */
static int msm_get_port_id(int be_id) /* sdm845.c:4456 */
{ /* sdm845.c:4457 */
	int afe_port_id; /* sdm845.c:4458 */
 /* sdm845.c:4459 */
	switch (be_id) { /* sdm845.c:4460 */

		.stream_name = "Slimbus7 Playback", /* sdm845.c:6240 */
		.cpu_dai_name = "msm-dai-q6-dev.16398", /* sdm845.c:6241 */
		.platform_name = "msm-pcm-routing", /* sdm845.c:6242 */
		.codec_name = "btfmslim_slave", /* sdm845.c:6243 */
		/* BT codec driver determines capabilities based on /* sdm845.c:6244 */
		 * dai name, bt codecdai name should always contains /* sdm845.c:6245 */
		 * supported usecase information /* sdm845.c:6246 */
		 */ /* sdm845.c:6247 */
		.codec_dai_name = "btfm_bt_sco_a2dp_slim_rx", /* sdm845.c:6248 */
		.no_pcm = 1, /* sdm845.c:6249 */
		.dpcm_playback = 1, /* sdm845.c:6250 */
		.id = MSM_BACKEND_DAI_SLIMBUS_7_RX, /* sdm845.c:6251 */
		.be_hw_params_fixup = msm_be_hw_params_fixup, /* sdm845.c:6252 */
		.ops = &msm_wcn_ops, /* sdm845.c:6253 */
		/* dai link has playback support */ /* sdm845.c:6254 */
		.ignore_pmdown_time = 1, /* sdm845.c:6255 */
		.ignore_suspend = 1, /* sdm845.c:6256 */
	}, /* sdm845.c:6257 */
	{ /* sdm845.c:6258 */
		.name = LPASS_BE_SLIMBUS_7_TX, /* sdm845.c:6259 */
		.stream_name = "Slimbus7 Capture", /* sdm845.c:6260 */
		.cpu_dai_name = "msm-dai-q6-dev.16399", /* sdm845.c:6261 */
		.platform_name = "msm-pcm-routing", /* sdm845.c:6262 */
		.codec_name = "btfmslim_slave", /* sdm845.c:6263 */
		.codec_dai_name = "btfm_bt_sco_slim_tx", /* sdm845.c:6264 */
		.no_pcm = 1, /* sdm845.c:6265 */
		.dpcm_capture = 1, /* sdm845.c:6266 */
		.id = MSM_BACKEND_DAI_SLIMBUS_7_TX, /* sdm845.c:6267 */
		.be_hw_params_fixup = msm_be_hw_params_fixup, /* sdm845.c:6268 */
		.ops = &msm_wcn_ops, /* sdm845.c:6269 */
		.ignore_suspend = 1, /* sdm845.c:6270 */
	}, /* sdm845.c:6271 */
	{ /* sdm845.c:6272 */
		.name = LPASS_BE_SLIMBUS_8_TX, /* sdm845.c:6273 */
		.stream_name = "Slimbus8 Capture", /* sdm845.c:6274 */
		.cpu_dai_name = "msm-dai-q6-dev.16401", /* sdm845.c:6275 */
		.platform_name = "msm-pcm-routing", /* sdm845.c:6276 */
		.codec_name = "btfmslim_slave", /* sdm845.c:6277 */
		.codec_dai_name = "btfm_fm_slim_tx", /* sdm845.c:6278 */
		.no_pcm = 1, /* sdm845.c:6279 */
		.dpcm_capture = 1, /* sdm845.c:6280 */
		.id = MSM_BACKEND_DAI_SLIMBUS_8_TX, /* sdm845.c:6281 */
		.be_hw_params_fixup = msm_be_hw_params_fixup, /* sdm845.c:6282 */
		.init = &msm_wcn_init, /* sdm845.c:6283 */
		.ops = &msm_wcn_ops, /* sdm845.c:6284 */
		.ignore_suspend = 1, /* sdm845.c:6285 */
	}, /* sdm845.c:6286 */
}; /* sdm845.c:6287 */
 /* sdm845.c:6288 */
static struct snd_soc_dai_link ext_disp_be_dai_link[] = { /* sdm845.c:6289 */
	/* DISP PORT BACK END DAI Link */ /* sdm845.c:6290 */
