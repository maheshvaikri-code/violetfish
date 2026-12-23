# Send to receipt through the gate, by latch count (D-260)

Three runs per tree on Aroora (12 cores, Linux 7.0.0-48) on 23 December 2026, one after another, alternating: `main` at `419a853`, before D-260, and `la`, `latch-ancestors` at `e8911a3`, after it. Release builds; `cc-measure --parts receipt --n 200 --latches 0,1000,10000`. Two other virtual machines of the owner's were running on the host. Each figure is median / 95th percentile / maximum in milliseconds, over 200 calls, as a range from the lowest of the three runs to the highest. Raw output in `main-run*/` and `la-run*/`.

| Case | main | la |
| --- | --- | --- |
| 0 other latch files, route not checked, plain credential, 1 at once: send to receipt | 0.08 / 0.11–0.12 / 0.24–0.29 | 0.08 / 0.10–0.12 / 0.27–0.29 |
| 0 other latch files, route not checked, plain credential, 1 at once: send to answer | 0.15–0.16 / 0.19–0.20 / 0.39–0.44 | 0.15–0.16 / 0.18–0.21 / 0.42–0.43 |
| 0 other latch files, route not checked, plain credential, 20 at once: send to receipt | 0.21–0.23 / 0.86–0.89 / 1.71–2.08 | 0.20–0.22 / 0.76–1.01 / 1.22–2.16 |
| 0 other latch files, route not checked, plain credential, 20 at once: send to answer | 0.42–0.48 / 1.03–1.21 / 1.86–2.77 | 0.42–0.46 / 1.03–1.38 / 1.38–2.30 |
| 0 other latch files, checked final, --final-hold 0, 1 at once: send to receipt | 0.18 / 0.21 / 0.37–0.39 | 0.18–0.19 / 0.21–0.22 / 0.37–0.39 |
| 0 other latch files, checked final, --final-hold 0, 1 at once: send to answer | 0.52–0.54 / 0.60 / 0.88–0.96 | 0.54–0.55 / 0.60–0.61 / 0.88–1.00 |
| 0 other latch files, checked final, --final-hold 0, 20 at once: send to receipt | 0.50–0.56 / 1.24–1.59 / 2.05–2.49 | 0.44–0.52 / 1.44–1.51 / 2.15–3.08 |
| 0 other latch files, checked final, --final-hold 0, 20 at once: send to answer | 1.97–2.00 / 3.09–3.19 / 3.78–4.80 | 1.99–2.17 / 3.31–3.64 / 4.24–5.33 |
| 1000 other latch files, route not checked, plain credential, 1 at once: send to receipt | 0.08 / 0.11–0.12 / 0.26–0.37 | 0.08–0.11 / 0.10–0.14 / 0.24–0.36 |
| 1000 other latch files, route not checked, plain credential, 1 at once: send to answer | 0.15–0.16 / 0.19–0.20 / 0.41–0.61 | 0.16–0.18 / 0.19–0.23 / 0.38–0.52 |
| 1000 other latch files, route not checked, plain credential, 20 at once: send to receipt | 0.21–0.23 / 0.85–0.87 / 1.41–1.63 | 0.21–0.26 / 0.82–0.87 / 1.52–1.88 |
| 1000 other latch files, route not checked, plain credential, 20 at once: send to answer | 0.42–0.58 / 1.14–1.26 / 1.67–2.37 | 0.44–0.56 / 1.21–1.35 / 1.95–2.40 |
| 1000 other latch files, checked final, --final-hold 0, 1 at once: send to receipt | 3.39–3.44 / 3.51–3.61 / 3.94–4.01 | 0.18–0.19 / 0.21–0.23 / 0.40–0.47 |
| 1000 other latch files, checked final, --final-hold 0, 1 at once: send to answer | 7.01–7.11 / 7.28–7.33 / 8.02–8.12 | 0.54 / 0.60–0.63 / 0.91–1.06 |
| 1000 other latch files, checked final, --final-hold 0, 20 at once: send to receipt | 8.70–9.16 / 12.4–12.8 / 13.9–15.8 | 0.49–0.54 / 1.49–1.69 / 2.18–3.89 |
| 1000 other latch files, checked final, --final-hold 0, 20 at once: send to answer | 44.5–45.8 / 73.3–75.6 / 76.6–85.9 | 2.02–2.08 / 3.15–3.54 / 3.96–5.69 |
| 10000 other latch files, route not checked, plain credential, 1 at once: send to receipt | 0.08 / 0.11 / 0.29–0.48 | 0.08–0.09 / 0.11–0.12 / 0.30–0.42 |
| 10000 other latch files, route not checked, plain credential, 1 at once: send to answer | 0.15–0.16 / 0.19–0.20 / 0.49–0.63 | 0.15–0.17 / 0.20–0.21 / 0.46–0.66 |
| 10000 other latch files, route not checked, plain credential, 20 at once: send to receipt | 0.22–0.24 / 0.91–1.28 / 1.30–2.37 | 0.23–0.35 / 0.98–1.17 / 1.54–1.88 |
| 10000 other latch files, route not checked, plain credential, 20 at once: send to answer | 0.48–0.59 / 1.19–1.65 / 2.13–2.99 | 0.51–0.74 / 1.40–1.60 / 1.89–2.73 |
| 10000 other latch files, checked final, --final-hold 0, 1 at once: send to receipt | 36.6–37.0 / 37.7–38.3 / 38.6–42.0 | 0.18–0.21 / 0.22–0.24 / 0.41–0.59 |
| 10000 other latch files, checked final, --final-hold 0, 1 at once: send to answer | 74.1–74.6 / 76.1–77.1 / 77.0–78.9 | 0.53–0.57 / 0.59–0.64 / 0.96–1.20 |
| 10000 other latch files, checked final, --final-hold 0, 20 at once: send to receipt | 101–103 / 120–122 / 132–142 | 0.59–0.71 / 1.67–2.05 / 2.46–3.35 |
| 10000 other latch files, checked final, --final-hold 0, 20 at once: send to answer | 490–500 / 826–839 / 863–874 | 2.27–2.40 / 3.74–3.86 / 4.79–5.09 |
