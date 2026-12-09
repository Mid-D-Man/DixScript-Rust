Lexer oracles, recorded from the ORIGINAL lexer (before the speed pass). Use them to prove a lexer rewrite changes nothing.

load_profile.rs   untracked harness: copy to dixscript/examples/load_profile.rs (never commit). Modes used:
                    tokhash <list-file>        one line per input and entry point: token count and 3 hashes
                    tokexh <maxlen> <random_n> hashes of every byte string up to maxlen over a 40-byte alphabet (+ prefixes) and random_n random ones
                    tokenize <file> | tokenizec <file>    tokenize only (full scanner / compact scanner), for callgrind
                  COMPACT=1 in the environment makes tokhash/tokexh run Tokenizer::tokenize_compact().to_tokens().
tok_gold.txt      expected output of: tokhash <list> where <list> has the 1106 files of fuzz/ (in `ls fuzz/*` order, as /tmp/fuzz/...)
                  followed by every mdix_files/**/*.mdix in sorted order (absolute paths). 4290 lines.
exh_old.txt       expected output of: tokexh 4 300000 /dev/null
fuzz/             the 1106 inputs (edge cases, the corpus files, 984 mutations). Extract to /tmp/fuzz.
Build: CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -p dixscript --example load_profile --no-default-features --features toml-support,rayon-support
