# Clean-room process

This project is an independent client for Dahua devices, written for
interoperability. It contains no Dahua code, binaries or assets. To keep it
that way, work is split into two kinds of session that never mix.

## Roles

**Analysis sessions** may inspect or disassemble the vendor application, capture
network traffic against devices the analyst owns, and read public sources.
Their only output into this repository is the `specs/` directory.

**Implementation sessions** write everything else. They are briefed only with
`specs/` and public documentation. They never open the vendor application
bundle, its libraries, or any analysis scratch output.

A person or agent that has done analysis work does not write implementation
code for the same protocol area.

## Rules for specs

1. Specs are prose and tables: message layouts, field meanings, state machines,
   and the constants required to interoperate.
2. No decompiled code, pseudocode transcribed from a decompiler, or vendor
   function/variable names used as code.
3. Every fact carries a provenance tag:
   - `[public]` with a reference (vendor HTTP API document, ONVIF, RFC,
     published third-party write-up),
   - `[capture]` observed in traffic against an owned device,
   - `[static]` derived from static analysis of the vendor application.
4. Sources are preferred in that order. Static analysis is used only where
   public documentation and captures leave a gap.
5. Unknowns are written down as unknowns, not guessed.

## Rules for the repository

- Nothing from the vendor bundle is copied in: no icons, strings, translations,
  databases, configuration files or server lists. Hostnames and ports needed
  for interoperability are recorded in specs as facts.
- Analysis scratch (decompiler projects, raw captures, notes) lives outside
  this repository.
- Test fixtures come from owned devices, with credentials, serial numbers and
  public IP addresses scrubbed.

## Audit before publishing

- Search the tree for vendor symbol names and vendor strings.
- Check that every spec fact has a provenance tag.
- Check that no fixture contains credentials or serial numbers.

## Legal note

The vendor's licence agreement may restrict reverse engineering. EU law
(Directive 2009/24/EC, Art. 6) permits decompilation where indispensable to
achieve interoperability; other jurisdictions differ. This document describes
a process, not legal advice.
