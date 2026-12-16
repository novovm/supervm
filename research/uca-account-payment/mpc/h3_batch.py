"""SIMD width is a qualification workload shape, not a dispatch policy."""
from hashlib import sha256
import sys
import h3_fee


def generate(width):
    if width < 2:
        raise ValueError("use h3_fee for one item")
    src = h3_fee.program()
    if sha256(src.encode()).hexdigest() != "6b854e318558f71c08dffa249a238795351bfe7204710da86c44ac8be7e9d518":
        raise ValueError("recheck scalar relation")
    src, output = src.split("print_ln('joint ")
    if src.count("sint.get_input_from(p)") != 4:
        raise ValueError("recheck secret inputs")
    return ("from Compiler.library import start_timer, stop_timer\nstart_timer(1)\n"
            + src.replace("sint.get_input_from(p)", f"sint.get_input_from(p, size={width})")
            + "public = [valid.reveal()] + [word.reveal() for word in header[0][:16]]\n"
            + f"for lane in range({width}):\n"
            + "    print_ln('joint ' + ' '.join(['%s'] * 17), *[x[lane] for x in public])\n"
            + "stop_timer(1)\n")


if __name__ == "__main__":
    sys.stdout.write(generate(int(sys.argv[1])))
