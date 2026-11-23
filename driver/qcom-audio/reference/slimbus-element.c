/* OnePlus android_kernel_oneplus_sdm845 commit 1f584f0f…. drivers/slimbus/slimbus.c,
 * excerpt: the element-access encoding (change value), and the define/connect/control entry
 * points. Each line ends with its source line number. */

int slim_xfer_msg(struct slim_controller *ctrl, struct slim_device *sbdev, /* slimbus.c:1070 */
			struct slim_ele_access *msg, u16 mc, u8 *rbuf, /* slimbus.c:1071 */
			const u8 *wbuf, u8 len) /* slimbus.c:1072 */
{ /* slimbus.c:1073 */
	DECLARE_COMPLETION_ONSTACK(complete); /* slimbus.c:1074 */
	DEFINE_SLIM_LDEST_TXN(txn_stack, mc, len, 6, rbuf, wbuf, sbdev->laddr); /* slimbus.c:1075 */
	struct slim_msg_txn *txn; /* slimbus.c:1076 */
	int ret; /* slimbus.c:1077 */
	u16 sl, cur; /* slimbus.c:1078 */
 /* slimbus.c:1079 */
	if (msg->comp && rbuf) { /* slimbus.c:1080 */
		txn = kmalloc(sizeof(struct slim_msg_txn), /* slimbus.c:1081 */
						GFP_KERNEL); /* slimbus.c:1082 */
		if (IS_ERR_OR_NULL(txn)) /* slimbus.c:1083 */
			return PTR_ERR(txn); /* slimbus.c:1084 */
		*txn = txn_stack; /* slimbus.c:1085 */
		txn->async = true; /* slimbus.c:1086 */
		txn->comp = msg->comp; /* slimbus.c:1087 */
	} else { /* slimbus.c:1088 */
		txn = &txn_stack; /* slimbus.c:1089 */
		if (rbuf) /* slimbus.c:1090 */
			txn->comp = &complete; /* slimbus.c:1091 */
	} /* slimbus.c:1092 */
 /* slimbus.c:1093 */
	ret = slim_ele_access_sanity(msg, mc, rbuf, wbuf, len); /* slimbus.c:1094 */
	if (ret) /* slimbus.c:1095 */
		goto xfer_err; /* slimbus.c:1096 */
 /* slimbus.c:1097 */
	sl = slim_slicesize(len); /* slimbus.c:1098 */
	dev_dbg(&ctrl->dev, "SB xfer msg:os:%x, len:%d, MC:%x, sl:%x\n", /* slimbus.c:1099 */
				msg->start_offset, len, mc, sl); /* slimbus.c:1100 */
 /* slimbus.c:1101 */
	cur = slim_slicecodefromsize(sl); /* slimbus.c:1102 */
	txn->ec = ((sl | (1 << 3)) | ((msg->start_offset & 0xFFF) << 4)); /* slimbus.c:1103 */
 /* slimbus.c:1104 */
	if (wbuf) /* slimbus.c:1105 */
		txn->rl += len; /* slimbus.c:1106 */
	if (rbuf) { /* slimbus.c:1107 */
		unsigned long flags; /* slimbus.c:1108 */
 /* slimbus.c:1109 */
		txn->rl++; /* slimbus.c:1110 */

int slim_connect_src(struct slim_device *sb, u32 srch, u16 chanh) /* slimbus.c:1443 */
{ /* slimbus.c:1444 */
	struct slim_controller *ctrl = sb->ctrl; /* slimbus.c:1445 */
	int ret; /* slimbus.c:1446 */
	u8 chan = SLIM_HDL_TO_CHIDX(chanh); /* slimbus.c:1447 */
	struct slim_ich *slc = &ctrl->chans[chan]; /* slimbus.c:1448 */
	enum slim_port_flow flow = SLIM_HDL_TO_FLOW(srch); /* slimbus.c:1449 */
	u8 la = SLIM_HDL_TO_LA(srch); /* slimbus.c:1450 */
	u8 pn = SLIM_HDL_TO_PORT(srch); /* slimbus.c:1451 */
 /* slimbus.c:1452 */
	/* manager ports don't have direction when they are allocated */ /* slimbus.c:1453 */
	if (la != SLIM_LA_MANAGER && flow != SLIM_SRC) /* slimbus.c:1454 */
		return -EINVAL; /* slimbus.c:1455 */
 /* slimbus.c:1456 */
	mutex_lock(&ctrl->sched.m_reconf); /* slimbus.c:1457 */
 /* slimbus.c:1458 */
	if (la == SLIM_LA_MANAGER) { /* slimbus.c:1459 */
		if (pn >= ctrl->nports || /* slimbus.c:1460 */
			ctrl->ports[pn].state != SLIM_P_UNCFG) { /* slimbus.c:1461 */
			ret = -EINVAL; /* slimbus.c:1462 */
			goto connect_src_err; /* slimbus.c:1463 */
		} /* slimbus.c:1464 */
	} /* slimbus.c:1465 */
 /* slimbus.c:1466 */
	if (slc->state == SLIM_CH_FREE) { /* slimbus.c:1467 */
		ret = -ENOTCONN; /* slimbus.c:1468 */
		goto connect_src_err; /* slimbus.c:1469 */
	} /* slimbus.c:1470 */

int slim_define_ch(struct slim_device *sb, struct slim_ch *prop, u16 *chanh, /* slimbus.c:2077 */
			u8 nchan, bool grp, u16 *grph) /* slimbus.c:2078 */
{ /* slimbus.c:2079 */
	struct slim_controller *ctrl = sb->ctrl; /* slimbus.c:2080 */
	int i, ret = 0; /* slimbus.c:2081 */
 /* slimbus.c:2082 */
	if (!ctrl || !chanh || !prop || !nchan) /* slimbus.c:2083 */
		return -EINVAL; /* slimbus.c:2084 */
	mutex_lock(&ctrl->sched.m_reconf); /* slimbus.c:2085 */
	for (i = 0; i < nchan; i++) { /* slimbus.c:2086 */
		u8 chan = SLIM_HDL_TO_CHIDX(chanh[i]); /* slimbus.c:2087 */
		struct slim_ich *slc = &ctrl->chans[chan]; /* slimbus.c:2088 */
 /* slimbus.c:2089 */
		dev_dbg(&ctrl->dev, "define_ch: ch:%d, state:%d", chan, /* slimbus.c:2090 */
				(int)ctrl->chans[chan].state); /* slimbus.c:2091 */
		if (slc->state < SLIM_CH_ALLOCATED) { /* slimbus.c:2092 */
			ret = -ENXIO; /* slimbus.c:2093 */
			goto err_define_ch; /* slimbus.c:2094 */
		} /* slimbus.c:2095 */
		if (slc->state >= SLIM_CH_DEFINED && slc->ref >= 2) { /* slimbus.c:2096 */
			if (prop->ratem != slc->prop.ratem || /* slimbus.c:2097 */
			prop->sampleszbits != slc->prop.sampleszbits || /* slimbus.c:2098 */
			prop->baser != slc->prop.baser) { /* slimbus.c:2099 */
				ret = -EISCONN; /* slimbus.c:2100 */
