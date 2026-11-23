/* OnePlus android_kernel_oneplus_sdm845 commit 1f584f0f…. drivers/slimbus/slim-msm-ngd.c,
 * excerpt: the message translation to the ADSP manager and the user-message payloads.
 * Each line ends with its source line number. */

static int ngd_xfer_msg(struct slim_controller *ctrl, struct slim_msg_txn *txn) /* slim-msm-ngd.c:414 */
{ /* slim-msm-ngd.c:415 */
	DECLARE_COMPLETION_ONSTACK(done); /* slim-msm-ngd.c:416 */
	DECLARE_COMPLETION_ONSTACK(tx_sent); /* slim-msm-ngd.c:417 */
 /* slim-msm-ngd.c:418 */
	struct msm_slim_ctrl *dev = slim_get_ctrldata(ctrl); /* slim-msm-ngd.c:419 */
	u32 *pbuf; /* slim-msm-ngd.c:420 */
	u8 *puc; /* slim-msm-ngd.c:421 */
	int ret = 0; /* slim-msm-ngd.c:422 */
	u8 la = txn->la; /* slim-msm-ngd.c:423 */
	u8 txn_mt; /* slim-msm-ngd.c:424 */
	u16 txn_mc = txn->mc; /* slim-msm-ngd.c:425 */
	u8 wbuf[SLIM_MSGQ_BUF_LEN]; /* slim-msm-ngd.c:426 */
	const u8 *old_wbuf = NULL; /* slim-msm-ngd.c:427 */
	bool report_sat = false; /* slim-msm-ngd.c:428 */
	bool sync_wr = true; /* slim-msm-ngd.c:429 */
	bool txn_async = txn->async; /* slim-msm-ngd.c:430 */
 /* slim-msm-ngd.c:431 */
	memset(wbuf, 0, sizeof(wbuf)); /* slim-msm-ngd.c:432 */
	if (txn->mc & SLIM_MSG_CLK_PAUSE_SEQ_FLG) /* slim-msm-ngd.c:433 */
		return -EPROTONOSUPPORT; /* slim-msm-ngd.c:434 */
 /* slim-msm-ngd.c:435 */
	if (txn->mt == SLIM_MSG_MT_CORE && /* slim-msm-ngd.c:436 */
		(txn->mc >= SLIM_MSG_MC_BEGIN_RECONFIGURATION && /* slim-msm-ngd.c:437 */
		 txn->mc <= SLIM_MSG_MC_RECONFIGURE_NOW)) /* slim-msm-ngd.c:438 */
		return 0; /* slim-msm-ngd.c:439 */
 /* slim-msm-ngd.c:440 */
	if (txn->mc == SLIM_USR_MC_REPORT_SATELLITE && /* slim-msm-ngd.c:441 */
		txn->mt == SLIM_MSG_MT_SRC_REFERRED_USER) /* slim-msm-ngd.c:442 */
		report_sat = true; /* slim-msm-ngd.c:443 */
	else /* slim-msm-ngd.c:444 */
		mutex_lock(&dev->tx_lock); /* slim-msm-ngd.c:445 */
 /* slim-msm-ngd.c:446 */
	if (!report_sat && !pm_runtime_enabled(dev->dev) && /* slim-msm-ngd.c:447 */
			dev->state == MSM_CTRL_ASLEEP) { /* slim-msm-ngd.c:448 */
		/* /* slim-msm-ngd.c:449 */
		 * Counter-part of system-suspend when runtime-pm is not enabled /* slim-msm-ngd.c:450 */
		 * This way, resume can be left empty and device will be put in /* slim-msm-ngd.c:451 */
		 * active mode only if client requests anything on the bus /* slim-msm-ngd.c:452 */
		 * If the state was DOWN, SSR UP notification will take /* slim-msm-ngd.c:453 */
		 * care of putting the device in active state. /* slim-msm-ngd.c:454 */
		 */ /* slim-msm-ngd.c:455 */
		mutex_unlock(&dev->tx_lock); /* slim-msm-ngd.c:456 */
		ret = ngd_slim_runtime_resume(dev->dev); /* slim-msm-ngd.c:457 */
 /* slim-msm-ngd.c:458 */
		if (ret) { /* slim-msm-ngd.c:459 */
			SLIM_ERR(dev, "slim resume failed ret:%d, state:%d", /* slim-msm-ngd.c:460 */
					ret, dev->state); /* slim-msm-ngd.c:461 */
			return -EREMOTEIO; /* slim-msm-ngd.c:462 */
		} /* slim-msm-ngd.c:463 */
		mutex_lock(&dev->tx_lock); /* slim-msm-ngd.c:464 */
	} /* slim-msm-ngd.c:465 */
 /* slim-msm-ngd.c:466 */
	/* If txn is tried when controller is down, wait for ADSP to boot */ /* slim-msm-ngd.c:467 */
	if (!report_sat) { /* slim-msm-ngd.c:468 */
		if (dev->state == MSM_CTRL_DOWN) { /* slim-msm-ngd.c:469 */
			u8 mc = (u8)txn->mc; /* slim-msm-ngd.c:470 */
			int timeout; /* slim-msm-ngd.c:471 */
 /* slim-msm-ngd.c:472 */
			mutex_unlock(&dev->tx_lock); /* slim-msm-ngd.c:473 */
			SLIM_INFO(dev, "ADSP slimbus not up yet\n"); /* slim-msm-ngd.c:474 */
			/* /* slim-msm-ngd.c:475 */
			 * Messages related to data channel management can't /* slim-msm-ngd.c:476 */
			 * wait since they are holding reconfiguration lock. /* slim-msm-ngd.c:477 */
			 * clk_pause in resume (which can change state back to /* slim-msm-ngd.c:478 */
			 * MSM_CTRL_AWAKE), will need that lock. /* slim-msm-ngd.c:479 */
			 * Port disconnection, channel removal calls should pass /* slim-msm-ngd.c:480 */
			 * through since there is no activity on the bus and /* slim-msm-ngd.c:481 */
			 * those calls are triggered by clients due to /* slim-msm-ngd.c:482 */
			 * device_down callback in that situation. /* slim-msm-ngd.c:483 */
			 * Returning 0 on the disconnections and /* slim-msm-ngd.c:484 */
			 * removals will ensure consistent state of channels, /* slim-msm-ngd.c:485 */
			 * ports with the HW /* slim-msm-ngd.c:486 */
			 * Remote requests to remove channel/port will be /* slim-msm-ngd.c:487 */
			 * returned from the path where they wait on /* slim-msm-ngd.c:488 */
			 * acknowledgment from ADSP /* slim-msm-ngd.c:489 */
			 */ /* slim-msm-ngd.c:490 */
			if ((txn->mt == SLIM_MSG_MT_DEST_REFERRED_USER) && /* slim-msm-ngd.c:491 */
				((mc == SLIM_USR_MC_CHAN_CTRL || /* slim-msm-ngd.c:492 */
				mc == SLIM_USR_MC_DISCONNECT_PORT || /* slim-msm-ngd.c:493 */
				mc == SLIM_USR_MC_RECONFIG_NOW))) /* slim-msm-ngd.c:494 */
				return -EREMOTEIO; /* slim-msm-ngd.c:495 */
			if ((txn->mt == SLIM_MSG_MT_CORE) && /* slim-msm-ngd.c:496 */
				((mc == SLIM_MSG_MC_DISCONNECT_PORT || /* slim-msm-ngd.c:497 */
				mc == SLIM_MSG_MC_NEXT_REMOVE_CHANNEL || /* slim-msm-ngd.c:498 */
				mc == SLIM_USR_MC_RECONFIG_NOW))) /* slim-msm-ngd.c:499 */
				return 0; /* slim-msm-ngd.c:500 */
			if ((txn->mt == SLIM_MSG_MT_CORE) && /* slim-msm-ngd.c:501 */
				((mc >= SLIM_MSG_MC_CONNECT_SOURCE && /* slim-msm-ngd.c:502 */
				mc <= SLIM_MSG_MC_CHANGE_CONTENT) || /* slim-msm-ngd.c:503 */
				(mc >= SLIM_MSG_MC_BEGIN_RECONFIGURATION && /* slim-msm-ngd.c:504 */
				mc <= SLIM_MSG_MC_RECONFIGURE_NOW))) /* slim-msm-ngd.c:505 */
				return -EREMOTEIO; /* slim-msm-ngd.c:506 */
			if ((txn->mt == SLIM_MSG_MT_DEST_REFERRED_USER) && /* slim-msm-ngd.c:507 */
				((mc >= SLIM_USR_MC_DEFINE_CHAN && /* slim-msm-ngd.c:508 */
				mc < SLIM_USR_MC_DISCONNECT_PORT))) /* slim-msm-ngd.c:509 */
				return -EREMOTEIO; /* slim-msm-ngd.c:510 */
			timeout = wait_for_completion_timeout(&dev->ctrl_up, /* slim-msm-ngd.c:511 */
							HZ); /* slim-msm-ngd.c:512 */
			if (!timeout) /* slim-msm-ngd.c:513 */
				return -ETIMEDOUT; /* slim-msm-ngd.c:514 */
			mutex_lock(&dev->tx_lock); /* slim-msm-ngd.c:515 */
		} /* slim-msm-ngd.c:516 */
 /* slim-msm-ngd.c:517 */
		mutex_unlock(&dev->tx_lock); /* slim-msm-ngd.c:518 */
		ret = msm_slim_get_ctrl(dev); /* slim-msm-ngd.c:519 */
		mutex_lock(&dev->tx_lock); /* slim-msm-ngd.c:520 */
		/* /* slim-msm-ngd.c:521 */
		 * Runtime-pm's callbacks are not called until runtime-pm's /* slim-msm-ngd.c:522 */
		 * error status is cleared /* slim-msm-ngd.c:523 */
		 * Setting runtime status to suspended clears the error /* slim-msm-ngd.c:524 */
		 * It also makes HW status cosistent with what SW has it here /* slim-msm-ngd.c:525 */
		 */ /* slim-msm-ngd.c:526 */
		if ((pm_runtime_enabled(dev->dev) && ret < 0) || /* slim-msm-ngd.c:527 */
				dev->state >= MSM_CTRL_ASLEEP) { /* slim-msm-ngd.c:528 */
			SLIM_ERR(dev, "slim ctrl vote failed ret:%d, state:%d", /* slim-msm-ngd.c:529 */
					ret, dev->state); /* slim-msm-ngd.c:530 */
			pm_runtime_set_suspended(dev->dev); /* slim-msm-ngd.c:531 */
			mutex_unlock(&dev->tx_lock); /* slim-msm-ngd.c:532 */
			msm_slim_put_ctrl(dev); /* slim-msm-ngd.c:533 */
			return -EREMOTEIO; /* slim-msm-ngd.c:534 */
		} /* slim-msm-ngd.c:535 */
		ret = ngd_check_hw_status(dev); /* slim-msm-ngd.c:536 */
		if (ret) { /* slim-msm-ngd.c:537 */
			mutex_unlock(&dev->tx_lock); /* slim-msm-ngd.c:538 */
			msm_slim_put_ctrl(dev); /* slim-msm-ngd.c:539 */
			return ret; /* slim-msm-ngd.c:540 */
		} /* slim-msm-ngd.c:541 */
	} /* slim-msm-ngd.c:542 */
 /* slim-msm-ngd.c:543 */
	if (txn->mt == SLIM_MSG_MT_CORE && /* slim-msm-ngd.c:544 */
		(txn->mc == SLIM_MSG_MC_CONNECT_SOURCE || /* slim-msm-ngd.c:545 */
		txn->mc == SLIM_MSG_MC_CONNECT_SINK || /* slim-msm-ngd.c:546 */
		txn->mc == SLIM_MSG_MC_DISCONNECT_PORT)) { /* slim-msm-ngd.c:547 */
		int i = 0; /* slim-msm-ngd.c:548 */
 /* slim-msm-ngd.c:549 */
		if (txn->mc != SLIM_MSG_MC_DISCONNECT_PORT) /* slim-msm-ngd.c:550 */
			SLIM_INFO(dev, /* slim-msm-ngd.c:551 */
				"Connect port: laddr 0x%x  port_num %d chan_num %d\n", /* slim-msm-ngd.c:552 */
					txn->la, txn->wbuf[0], txn->wbuf[1]); /* slim-msm-ngd.c:553 */
		else /* slim-msm-ngd.c:554 */
			SLIM_INFO(dev, /* slim-msm-ngd.c:555 */
				"Disconnect port: laddr 0x%x  port_num %d\n", /* slim-msm-ngd.c:556 */
					txn->la, txn->wbuf[0]); /* slim-msm-ngd.c:557 */
		txn->mt = SLIM_MSG_MT_DEST_REFERRED_USER; /* slim-msm-ngd.c:558 */
		if (txn->mc == SLIM_MSG_MC_CONNECT_SOURCE) /* slim-msm-ngd.c:559 */
			txn->mc = SLIM_USR_MC_CONNECT_SRC; /* slim-msm-ngd.c:560 */
		else if (txn->mc == SLIM_MSG_MC_CONNECT_SINK) /* slim-msm-ngd.c:561 */
			txn->mc = SLIM_USR_MC_CONNECT_SINK; /* slim-msm-ngd.c:562 */
		else if (txn->mc == SLIM_MSG_MC_DISCONNECT_PORT) /* slim-msm-ngd.c:563 */
			txn->mc = SLIM_USR_MC_DISCONNECT_PORT; /* slim-msm-ngd.c:564 */
		if (txn->la == SLIM_LA_MGR) { /* slim-msm-ngd.c:565 */
			if (dev->pgdla == SLIM_LA_MGR) { /* slim-msm-ngd.c:566 */
				u8 ea[] = {0, QC_DEVID_PGD, 0, 0, QC_MFGID_MSB, /* slim-msm-ngd.c:567 */
						QC_MFGID_LSB}; /* slim-msm-ngd.c:568 */
				ea[2] = (u8)(dev->pdata.eapc & 0xFF); /* slim-msm-ngd.c:569 */
				ea[3] = (u8)((dev->pdata.eapc & 0xFF00) >> 8); /* slim-msm-ngd.c:570 */
				mutex_unlock(&dev->tx_lock); /* slim-msm-ngd.c:571 */
				ret = dev->ctrl.get_laddr(&dev->ctrl, ea, 6, /* slim-msm-ngd.c:572 */
						&dev->pgdla); /* slim-msm-ngd.c:573 */
				SLIM_DBG(dev, "SLIM PGD LA:0x%x, ret:%d\n", /* slim-msm-ngd.c:574 */
					dev->pgdla, ret); /* slim-msm-ngd.c:575 */
				if (ret) { /* slim-msm-ngd.c:576 */
					SLIM_ERR(dev, /* slim-msm-ngd.c:577 */
						"Incorrect SLIM-PGD EAPC:0x%x\n", /* slim-msm-ngd.c:578 */
							dev->pdata.eapc); /* slim-msm-ngd.c:579 */
					return ret; /* slim-msm-ngd.c:580 */
				} /* slim-msm-ngd.c:581 */
				mutex_lock(&dev->tx_lock); /* slim-msm-ngd.c:582 */
			} /* slim-msm-ngd.c:583 */
			txn->la = dev->pgdla; /* slim-msm-ngd.c:584 */
		} /* slim-msm-ngd.c:585 */
		wbuf[i++] = txn->la; /* slim-msm-ngd.c:586 */
		la = SLIM_LA_MGR; /* slim-msm-ngd.c:587 */
		wbuf[i++] = txn->wbuf[0]; /* slim-msm-ngd.c:588 */
		if (txn->mc != SLIM_USR_MC_DISCONNECT_PORT) /* slim-msm-ngd.c:589 */
			wbuf[i++] = txn->wbuf[1]; /* slim-msm-ngd.c:590 */
		ret = ngd_get_tid(ctrl, txn, &wbuf[i++], &done); /* slim-msm-ngd.c:591 */
		if (ret) { /* slim-msm-ngd.c:592 */
			SLIM_ERR(dev, "TID for connect/disconnect fail:%d\n", /* slim-msm-ngd.c:593 */
					ret); /* slim-msm-ngd.c:594 */
			goto ngd_xfer_err; /* slim-msm-ngd.c:595 */
		} /* slim-msm-ngd.c:596 */
		txn->len = i; /* slim-msm-ngd.c:597 */
		old_wbuf = txn->wbuf; /* slim-msm-ngd.c:598 */
		txn->wbuf = wbuf; /* slim-msm-ngd.c:599 */
		txn->rl = txn->len + 4; /* slim-msm-ngd.c:600 */
