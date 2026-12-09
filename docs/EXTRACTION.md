# Extraction inventory

The existing public ko-eng foundation supplies lifecycle locking, signed download verification, transaction journal, trial and rollback primitives, process handoff, updater checker and original tests. The standalone foreground native shell, generic job/diagnostic states and JSON storage are extracted from the other existing desktop implementation; project-specific settings accessors and permission buttons were removed. Only generic infrastructure was copied. No product-specific engine or identifiers were included.

Changes are limited to neutral names, build-time configuration, removal of app-specific settings and controls, and a minimal non-publishing CI. The foreground shell is the small original shell rather than a copy of the newer product UI. Resident tray/autostart implementation, package-specific layouts and release workflow are not imported. The standalone updater is not automatically connected to the GUI. No performance or cross-platform test result is asserted for this extracted snapshot.

Dependency lock generation and review remain outstanding; no production release is enabled.
