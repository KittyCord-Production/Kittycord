const functions = new Map<string, (value: number) => number>([
    ["sqrt", Math.sqrt], ["abs", Math.abs], ["round", Math.round], ["floor", Math.floor],
    ["ceil", Math.ceil], ["sin", Math.sin], ["cos", Math.cos], ["tan", Math.tan],
    ["log", Math.log10], ["ln", Math.log],
]);

const precedence = new Map([["+", 1], ["-", 1], ["*", 2], ["/", 2], ["%", 2], ["of", 2], ["^", 3]]);

export function calculate(query: string) {
    if (!/\d/.test(query) || !/[+\-*/^%]|\b(sqrt|abs|round|floor|ceil|sin|cos|tan|log|ln|of)\b/i.test(query)) return;
    const tokens = query.trim().toLowerCase().match(/\d[\d,]*(?:\.\d+)?|[a-z]+|[^ ]/g) ?? [];
    let index = 0;

    function expression(minimum: number): { value: number; percent: boolean; } {
        let sign = 1;
        while (tokens[index] === "-") {
            sign *= -1;
            index++;
        }
        const token = tokens[index++];
        const fn = functions.get(token);
        let value: number;
        if (token === "(" || fn) {
            if (fn && tokens[index++] !== "(") throw new Error();
            const inner = expression(1);
            if (tokens[index++] !== ")") throw new Error();
            value = inner.percent ? inner.value / 100 : inner.value;
            if (fn) value = fn(value);
        } else if (token === "pi") value = Math.PI;
        else if (token === "e") value = Math.E;
        else if (/^\d/.test(token)) value = Number(token.replaceAll(",", ""));
        else throw new Error();
        value *= sign;
        let percent = tokens[index] === "%" && !/^[\d(]/.test(tokens[index + 1]);
        if (percent) index++;

        while ((precedence.get(tokens[index]) ?? 0) >= minimum) {
            const op = tokens[index++];
            if (op === "%" && !/^[\d(]/.test(tokens[index])) throw new Error();
            const right = expression(precedence.get(op)! + (op === "^" ? 0 : 1));
            const b = right.percent ? right.value / 100 : right.value;
            if (op === "+" || op === "-") {
                const amount = right.percent ? value * b : b;
                value = op === "+" ? value + amount : value - amount;
            } else {
                if (percent) value /= 100;
                if (op === "^") value **= b;
                else if (op === "/") value /= b;
                else if (op === "%") value %= b;
                else value *= b;
            }
            percent = false;
        }
        return { value, percent };
    }

    try {
        const result = expression(1);
        if (index !== tokens.length || !Number.isFinite(result.value)) return;
        const value = parseFloat((result.percent ? result.value / 100 : result.value).toPrecision(12));
        return { plain: String(value), formatted: value.toLocaleString("en-US", { maximumFractionDigits: 8 }) };
    } catch {
        return;
    }
}
