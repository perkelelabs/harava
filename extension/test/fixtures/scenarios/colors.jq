# The suggestions and the usage have one size of each color: orange from
# 10 GB, brown from 1 GB, yellow from 100 MB and no color below 100 MB, as the
# removal list and the history of the color check in window-check.js.
.suggestions[0].bytes = 17000000000
| .suggestions[1].bytes = 2400000000
| .suggestions[2].bytes = 420000000
| .suggestions += [.suggestions[2] + {id: "a1b2c3d4e5f60718", name: "small-scratch", bytes: 52000000}]
| .usage |= [.[0] + {bytes: 17000000000}, .[1] + {bytes: 2400000000}, .[2] + {bytes: 420000000},
    .[3] + {bytes: 52000000}]
| .suggested_count = (.suggestions | length)
| .suggested_bytes = ([.suggestions[].bytes] | add)
