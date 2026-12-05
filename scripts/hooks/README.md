# Guard boundary

The guard is friction, not authentication or a shell sandbox. Arbitrary interpreters, aliases, unsupported tools and malformed host input can bypass it. Its existing fail-open adapter behavior is intentional; repository checks and an independently administered host remain necessary. Do not interpret `allow` as proof that a command is safe.
