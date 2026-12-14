#!/bin/sh
# Runs as root before the tuxhub package is removed (RPM %preun, DEB prerm).
# Systems, shipped with tuxhub, may have set up a helper, its services and
# polkit actions as root; they go with tuxhub. Updates keep them: RPM passes
# the number of installations left (0 when removed), DEB says `remove`.
# A failure never stops the removal. The home folders are not touched:
# settings and history of Systems stay.
case "${1:-}" in
  0 | remove) ;;
  *) exit 0 ;;
esac
systems=/usr/lib/tuxhub/systems/tuxhub-systems
if [ -x "$systems" ]; then
  "$systems" package-remove || echo "tuxhub: the helper of Systems stays installed" >&2
fi
exit 0
