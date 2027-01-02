# Flowcharts

Each flowchart of this page is a `mermaid` code block. In Oryx, press `Ctrl+E` to read its source.

## Night shift

Boxes, decisions, a group, words on the lines, a thick line and a dotted line that goes back.

```mermaid
flowchart TD
  dusk([Dusk]) --> watch[Watch the queue]
  watch --> ring{Did it ring?}
  ring -- no --> watch
  ring -- yes --> seen
  subgraph fix [Repair by candlelight]
    seen{Seen it before?} -- yes --> run[[Follow the runbook]]
    seen -- no --> trace[Trace the fault] --> write[Write the fix]
  end
  run --> log[(Night log)]
  write --> log
  log == first light ==> dawn([Dawn])
  log -. still night .-> watch
```

## Handover

`LR` makes a flowchart go from left to right, and `TD` from top to bottom.

```mermaid
flowchart LR
  dawn([Dawn]) --> read[Read the night log] --> open{Still open?}
  open -- yes --> hand[Hand it over]
  open -- no --> sleep([Sleep])
  hand --> sleep
```

## The shapes

The brackets around a label give its shape. A long label is cut into lines.

```mermaid
flowchart LR
  a[Rectangle] --- b(Rounded) --- c([Stadium]) --- d[[Subroutine]] --- e[(Database)]
  f((Circle)) --- g(((Double))) --- h{Decision} --- i{{Hexagon}} --- j(-Ellipse-)
  k>Odd] --- l[/Lean right/] --- m[\Lean left\] --- n[/Trapezoid\] --- o[\Inverted/]
  A --> B((B)) --> C{C} --> D{{D}} --> E[(E)]
  p[A label of several words that goes on for a while] --> q([A label of several words that goes on for a while]) --> r{A label of several words that goes on for a while} --> s((A label of several words that goes on for a while))
```

## The lines and their ends

From top to bottom: an arrow, a plain line, a circle, a cross in its own color, an arrow at both ends, a cross at both ends, a thick line, a dotted line, a longer line, an animated line (dashed in Oryx) and a line with a long text.

```mermaid
---
title: Lines and their ends
---
flowchart LR
  a1[One] --> b1[Two]
  a2[One] --- b2[Two]
  a3[One] --o b3((Two))
  a4[One] --x b4{Two}
  a5[One] <--> b5([Two])
  a6[One] x--x b6[Two]
  a7[One] ==>|thick| b7[Two]
  a8[One] -.->|dotted| b8[Two]
  a9[One] ----> b9[Two]
  a10[One] e1@--> b10[Two]
  e1@{ animate: true }
  a11[One] -->|a longer text on the line that is cut| b11[Two]
  linkStyle 3 stroke:#bf616a,stroke-width:4px,color:#bf616a
```

## Groups and colors

A group can be inside another group and can have its own direction. A line can go from one group to another. `classDef` and `style` give your own colors.

```mermaid
flowchart TB
  c1 --> a2
  subgraph one
    a1 --> a2
  end
  subgraph two [A group with its direction]
    direction LR
    b1 --> b2
    subgraph inner
      i1 --> i2
    end
  end
  subgraph three
    c1 --> c2
  end
  subgraph empty [Nothing in it]
  end
  one --> two
  three --> two
  two --> c2
  c2 --> empty
  c1 --> c1
  classDef warm fill:#a3541f,stroke:#f90,stroke-width:3px,color:#fff
  class a1,i2 warm
  style one fill:#fff8dc,stroke:#333
  style b2 fill:#300,stroke-dasharray:5 5
```

## Right angles

The lines turn at right angles by default.

```mermaid
flowchart TD
  A[Hungry] -->|Open the fridge| B(Look inside)
  B --> C{What is left?}
  C -->|Eggs| D[Omelette]
  C -->|Bread| E[Toast]
  C -->|Nothing| F[Bakery]
  D & E & F --> G((Full))
  G --> A
```

## Curves

The same flowchart, with `curve: basis` in its config.

```mermaid
---
config:
  flowchart:
    curve: basis
---
flowchart TD
  A[Hungry] -->|Open the fridge| B(Look inside)
  B --> C{What is left?}
  C -->|Eggs| D[Omelette]
  C -->|Bread| E[Toast]
  C -->|Nothing| F[Bakery]
  D & E & F --> G((Full))
  G --> A
```

## Straight lines

The same flowchart, with `curve: linear` in its config.

```mermaid
---
config:
  flowchart:
    curve: linear
---
flowchart TD
  A[Hungry] -->|Open the fridge| B(Look inside)
  B --> C{What is left?}
  C -->|Eggs| D[Omelette]
  C -->|Bread| E[Toast]
  C -->|Nothing| F[Bakery]
  D & E & F --> G((Full))
  G --> A
```

## Arabic

`RL` makes a flowchart go from right to left. The labels are in Arabic.

```mermaid
flowchart RL
  a["مرحبا بالعالم هذا نص طويل في Oryx 42 مرحبا"] -->|نعم| b{"هل انتهى؟"}
  b -- لا --> a
  b -- نعم --> c([النهاية])
```

## A build

A longer flowchart: a program is tested, built and released.

```mermaid
flowchart TD
  push[git push] --> lint[Lint] & unit[Unit tests] & build[Build]
  lint --> ok{All green?}
  unit --> ok
  build --> ok
  ok -- no --> mail[Mail the author] --> push
  ok -- yes --> stage[Deploy to staging]
  subgraph release [Release]
    stage --> smoke[[Smoke tests]]
    smoke --> gate{Approved?}
    gate -- yes --> prod[(Production)]
    gate -- no --> hold>On hold]
  end
  prod --> watch((Watch))
  hold -.-> stage
```

## A mistake

The third line has a bracket that is not closed. The block is shown as code, and a line under it names the mistake.

```mermaid
flowchart TD
  A[One] --> B[Two]
  B --> C[Three
  C --> D
```
