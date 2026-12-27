#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "=== 1. Relative Markdown Link Verification ==="
perl -e '
  use strict;
  use warnings;
  use File::Basename;
  use File::Find;

  my @files = ("README.md");
  push @files, "CHANGELOG.md" if -f "CHANGELOG.md";
  find(sub {
    push @files, $File::Find::name if -f $_ && /\.md$/;
  }, "docs");
  @files = sort @files;

  my $errors = 0;
  for my $f (@files) {
    open my $fh, "<", $f or die "Cannot open $f: $!";
    my $in_code = 0;
    while (<$fh>) {
      $in_code = !$in_code if /^```/;
      next if $in_code;
      while (/\[[^\]]+\]\(([^)#]+)\)/g) {
        my $link = $1;
        next if $link =~ m{^(?:https?://|mailto:)};
        my $target = dirname($f) . "/" . $link;
        if (! -e $target) {
          print "BROKEN LINK: $f -> $link ($target)\n";
          $errors++;
        }
      }
    }
    close $fh;
  }
  die "Found $errors broken relative markdown link(s)\n" if $errors;
  print "  [OK] All relative markdown links verified across " . scalar(@files) . " file(s).\n";
'

echo "=== 2. Bilingual File & Heading Count Parity ==="
perl -e '
  use strict;
  use warnings;
  use File::Find;

  my (%zh, %en);
  find(sub {
    return unless -f $_;
    my $p = $File::Find::name;
    if ($p =~ /^(.*)\.zh\.md$/) { $zh{$1} = $p; }
    elsif ($p =~ /^(.*)\.en\.md$/) { $en{$1} = $p; }
  }, "docs");

  sub count_headings {
    my ($path) = @_;
    open my $fh, "<", $path or die "Cannot open $path: $!";
    my ($in_code, $n) = (0, 0);
    while (<$fh>) {
      $in_code = !$in_code if /^```/;
      next if $in_code;
      $n++ if /^#+\s+/;
    }
    close $fh;
    return $n;
  }

  my %all = map { $_ => 1 } (keys %zh, keys %en);
  for my $base (sort keys %all) {
    die "Missing .zh.md counterpart for $base.en.md\n" unless exists $zh{$base};
    die "Missing .en.md counterpart for $base.zh.md\n" unless exists $en{$base};
    my $zh_h = count_headings($zh{$base});
    my $en_h = count_headings($en{$base});
    die "Heading count mismatch in $base: zh=$zh_h vs en=$en_h\n" if $zh_h != $en_h;
    print "  [OK] $base.{zh,en}.md ($zh_h headings)\n";
  }
'

echo "=== 3. Bilingual Spec <-> Rust Test 1-to-1 Parity ==="
perl -e '
  use strict;
  use warnings;

  my @zh_specs = sort grep { $_ !~ m{/README\.zh\.md$} } glob("docs/specs/*.zh.md");
  my %spec_ids;

  for my $zh_file (@zh_specs) {
    (my $en_file = $zh_file) =~ s/\.zh\.md$/.en.md/;
    die "Missing English spec $en_file\n" unless -f $en_file;

    sub extract_ids {
      my ($file) = @_;
      open my $fh, "<", $file or die "Cannot open $file: $!";
      my (%seen, @ordered);
      my $in_code = 0;
      while (<$fh>) {
        $in_code = !$in_code if /^```/;
        next if $in_code;
        next if /\bDeprecated\b/i;
        while (/\b(T-[A-Z]{2,4}-[0-9]{3})\b/g) {
          if (!$seen{$1}++) {
            push @ordered, $1;
          }
        }
      }
      close $fh;
      return @ordered;
    }

    my @zh_ids = extract_ids($zh_file);
    my @en_ids = extract_ids($en_file);
    die "Spec ID mismatch between $zh_file [@zh_ids] and $en_file [@en_ids]\n"
      if join(",", @zh_ids) ne join(",", @en_ids);
    die "No T-<MOD>-<NNN> test IDs declared in $zh_file\n" unless @zh_ids;

    for my $id (@zh_ids) {
      die "Duplicate Spec ID $id across multiple spec files\n" if exists $spec_ids{$id};
      $spec_ids{$id} = $zh_file;
    }
    print "  [OK] $zh_file & $en_file -> " . scalar(@zh_ids) . " ID(s)\n";
  }

  my @search_dirs = grep { -d $_ } ("src", "tests");
  my %code_ids;
  if (@search_dirs) {
    my @matches = `grep -rhoE "fn t_[a-z]{2,4}_[0-9]{3}_[a-z0-9_]+" @search_dirs 2>/dev/null || true`;
    chomp @matches;
    for my $m (@matches) {
      if ($m =~ /^fn t_([a-z]{2,4})_([0-9]{3})_/) {
        my $id = "T-" . uc($1) . "-" . $2;
        die "Duplicate Rust test function for Spec ID $id ($m)\n" if exists $code_ids{$id};
        $code_ids{$id} = $m;
      }
    }
  }

  for my $id (sort keys %spec_ids) {
    die "Missing Rust test function for Spec ID $id (defined in $spec_ids{$id})\n"
      unless exists $code_ids{$id};
  }
  for my $id (sort keys %code_ids) {
    die "Orphan Rust test function $code_ids{$id} has no matching Spec ID $id\n"
      unless exists $spec_ids{$id};
  }
  print "  [OK] Bidirectional 1-to-1 parity verified across " . scalar(keys %spec_ids) . " Spec ID(s)!\n";
'
