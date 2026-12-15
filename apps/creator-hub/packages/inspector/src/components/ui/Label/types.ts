export type Props = {
  text: React.ReactNode;
  className?: string;
  header?: boolean;
  htmlFor?: string;
  /** Show the text as written: units and axis letters beside an input are not Title Cased. */
  keepCase?: boolean;
};
