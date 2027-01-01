# Run from the repository root in a clean checkout or after staging files.
require "yaml"

files = IO.popen(%w[git ls-files -z], &:read).split("\0")
abort "Cannot read the Git index" unless $?.success?

private_paths = files.select do |path|
  path.match?(%r{\A(TTPlayer|private)(/|\z)}i) ||
    path.match?(/\AMediaFacet-(技术评估与开发方案|Codex开发提示词手册)-.*\.md\z/)
end
abort "Local files found in Git: #{private_paths.join(', ')}" unless private_paths.empty?

readmes = %w[README.md README.zh-CN.md]
(readmes + %w[WORKFLOW.md AGENTS.md]).each do |doc|
  abort "Missing #{doc}" unless files.include?(doc)
  links = File.read(doc).scan(/\]\(([^)]+)\)/).flatten
  (readmes - [doc]).each do |other|
    abort "#{doc} needs a link to #{other}" unless links.include?(other)
  end
  links.each do |link|
    next if link.start_with?("#") || link.match?(/\A[a-z]+:/i)
    path = link.split("#", 2).first
    abort "Broken link in #{doc}: #{link}" unless files.include?(path)
  end
end

mac = YAML.safe_load(File.read(".github/workflows/macos.yml"))
events = mac.fetch("on")
unless events.keys.sort == %w[schedule workflow_dispatch] &&
       events["schedule"] == [{ "cron" => "17 3 * * *" }]
  abort "macOS must run only on daily schedule and manual dispatch"
end
routine = YAML.safe_load(File.read(".github/workflows/check.yml"))
routine.fetch("jobs").each do |name, job|
  runners = [job["runs-on"], job.dig("strategy", "matrix")]
  abort "Move macOS job #{name} to macos.yml" if runners.to_s.match?(/macos-/i)
end
puts "Public files, documentation links and macOS triggers checked."
