# Lichess trust root

GTS Root R4, obtained over verified HTTPS from Google's official repository:
https://pki.goog/repo/certs/gtsr4.pem
Repository: https://pki.goog/repository/

DER SHA-256: `349dfa4058c5e263123b398ae795573c4e1313c83fe68f93556cd5e8031b3c7d`.
Self-signed subject: Google Trust Services LLC, GTS Root R4.
Validity: 2016-06-22 through 2036-06-22.

The public lichess.org certificate observed on 2026-11-10 is issued by WE1,
which chains to this root. The previous Let's Encrypt-only Webb3 grant failed
native verification with UnknownIssuer. Keep the applications' CA grants
separate. Certificate hostname, chain and time verification remain enabled.
